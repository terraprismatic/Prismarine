//! Only the two real player input blocks drive the native Versus cursors.
use super::*;
use crate::bridge::{Pick, Selection};
use crate::input::InputBlock;
use crate::stage::replay::network::{self, Settings};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Default)]
struct Menu {
    initialized: [bool; 2],
    playback_polls: usize,
    tick: usize,
    last: Option<Selection>,
    restore: Option<[Pick; 2]>,
    restored_or_cancelled: [bool; 2],
    held: [u8; 2],
    focus_tap: [bool; 2],
    done: bool,
    returned: bool,
    leave: bool,
}

pub(super) fn card_initialized(side: usize) {
    MENU.with_borrow_mut(|m| m.initialized[side] = true);
}

thread_local! {
    static MENU: RefCell<Menu> = RefCell::new(Menu::default());
}

fn read_state(base: usize, ready: [u32; 2]) -> Result<Selection> {
    let read = |a| crate::observe::word(&LocalMemory, a).ok_or("unreadable selection");
    let app = read(base + layout::APP_ROOT)? as usize;
    let (_, _, menu) = update_tasks(&LocalMemory, app)
        .and_then(|list| list.into_iter().find(|t| t.0 == 11))
        .ok_or("missing character menu")?;
    let mut picks = Pick::DEFAULTS;
    for (side, pick) in picks.iter_mut().enumerate() {
        let cards = read(base + 0x1d1a28 + side * 4)? as usize;
        pick.character = read(menu + 0x104 + side * 0xd8)?
            .try_into()
            .map_err(|_| "invalid character cursor")?;
        pick.card = read(cards + 0x1c0)?
            .try_into()
            .map_err(|_| "invalid card cursor")?;
        if !pick.valid() || ready[side] > 1 {
            report(json!({"event":"bad_selector","side":side,"pick":pick,"ready":ready}));
            return Err("unsupported character or card cursor");
        }
    }
    Ok(Selection {
        picks,
        ready: ready.map(|v| v == 1),
    })
}

// v1.10c Versus navigation at RVA 0x1a9ad8, ordered up, down, left, right.
// Slot 19 is not a fighter. Keep both cursors on explicit picks and
// route automated tests through the same native button presses as players.
const GRID: [[u8; 4]; Pick::CHARACTERS.len()] = [
    [17, 2, 1, 1],
    [18, 4, 0, 0],
    [0, 5, 4, 3],
    [1, 6, 2, 4],
    [1, 7, 3, 2],
    [2, 8, 7, 6],
    [3, 9, 5, 7],
    [4, 10, 6, 5],
    [5, 11, 10, 9],
    [6, 12, 8, 10],
    [7, 13, 9, 8],
    [8, 14, 13, 12],
    [9, 15, 11, 13],
    [10, 16, 12, 11],
    [11, 17, 16, 15],
    [12, 18, 14, 16],
    [13, 19, 15, 14],
    [14, 0, 19, 18],
    [15, 1, 17, 19],
];

fn directions(character: u8) -> impl Iterator<Item = (u8, u8)> {
    [16, 32, 64, 128]
        .into_iter()
        .zip(GRID[character as usize])
        .filter(|&(_, next)| (next as usize) < GRID.len())
}

fn scripted_direction(from: u8, to: u8) -> u8 {
    let mut queue = std::collections::VecDeque::from([(from, 0)]);
    let mut seen = [false; GRID.len()];
    seen[from as usize] = true;
    while let Some((current, first)) = queue.pop_front() {
        if current == to {
            return first;
        }
        for (button, next) in directions(current) {
            if !seen[next as usize] {
                seen[next as usize] = true;
                queue.push_back((next, if first == 0 { button } else { first }));
            }
        }
    }
    0
}

// Focus alone cycles cards on release, so only forward it together
// with an allowed direction.
fn buttons(pick: Pick, ready: bool, input: u8, previous: u8) -> u8 {
    let pressed = input & !previous;
    if ready {
        return pressed & 6;
    }
    if pressed & 0xf0 == 0 {
        return pressed & 1;
    }
    if input & 8 == 0 {
        return directions(pick.character)
            .find(|(button, _)| pressed & button != 0)
            .map_or(0, |(button, _)| button);
    }
    card_step(pressed & 0x50 != 0)
}

fn card_step(left: bool) -> u8 {
    if left { 72 } else { 136 }
}

fn scripted(tick: usize, state: Selection, settings: Settings) -> u8 {
    let i = settings.seat;
    // The two-window test exercises unready before choosing the target.
    if tick < 100 {
        return match (i, tick) {
            (0, 60) => 1,
            (0, 80) => 4,
            _ => 0,
        };
    }
    if !tick.is_multiple_of(20) || state.ready[i] {
        return 0;
    }
    move_toward(state.picks[i], settings.picks[i]).unwrap_or(1)
}

fn move_toward(pick: Pick, target: Pick) -> Option<u8> {
    if pick.character != target.character {
        Some(scripted_direction(pick.character, target.character))
    } else if pick.card != target.card {
        let distance = (target.card + Pick::CARD_COUNT - pick.card) % Pick::CARD_COUNT;
        Some(card_step(distance > Pick::CARD_COUNT / 2))
    } else {
        None
    }
}

// Use ordinary synchronized cursor presses, never an automatic confirmation.
// A fresh physical press or a stalled cursor returns control to the player.
const RESTORE_END: usize = 120;

impl Menu {
    fn restore_input(&mut self, seat: usize, state: Selection, input: u8) -> u8 {
        let Some(target) = self.restore else {
            return input;
        };
        if self.tick < 30 || self.restored_or_cancelled[seat] {
            return input;
        }
        let step = move_toward(state.picks[seat], target[seat]);
        if step.is_none() || state.ready[seat] || self.tick >= RESTORE_END || input != 0 {
            self.restored_or_cancelled[seat] = true;
            return input;
        }
        if self.tick.is_multiple_of(3) {
            step.unwrap_or(0)
        } else {
            0
        }
    }
}

// Some two-player keyboard layouts route arrows outside the P1 block.
// Offer the stock navigation keys only while this game owns focus.
pub(super) fn navigation_keys() -> u8 {
    focused_keys(&[(0x10, 8), (0x25, 64), (0x26, 16), (0x27, 128), (0x28, 32)])
}

fn focused_keys(keys: &[(i32, u8)]) -> u8 {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> usize;
        fn GetWindowThreadProcessId(window: usize, pid: *mut u32) -> u32;
        fn GetAsyncKeyState(key: i32) -> i16;
    }
    let mut pid = 0;
    // SAFETY: The process ID output is writable. Callers supply fixed VK codes.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        if pid != std::process::id() {
            return 0;
        }
        keys.iter().copied().fold(0, |mask, (vk, bit)| {
            if GetAsyncKeyState(vk) < 0 {
                mask | bit
            } else {
                mask
            }
        })
    }
}

pub(super) fn inject(base: usize, pair: [u8; 2]) -> Result<()> {
    inject_devices(base, [pair[0], pair[1], 0])
}

pub(super) fn inject_devices(base: usize, devices: [u8; 3]) -> Result<()> {
    for (side, input) in devices.into_iter().enumerate() {
        let addr = base + layout::P1_INPUT + side * layout::INPUT_BLOCK_LEN;
        let mut bytes = [0; layout::INPUT_BLOCK_LEN];
        if !LocalMemory.read(addr + 4 * layout::INPUT_BLOCK_LEN, &mut bytes) {
            return Err("missing prior menu poll");
        }
        let next = InputBlock::decode(&bytes)
            .ok_or("bad menu block")?
            .device_poll(input.into());
        // SAFETY: Verified game device blocks and shared menu block.
        unsafe {
            std::ptr::copy_nonoverlapping(
                next.words().as_ptr(),
                addr as *mut u32,
                next.words().len(),
            )
        };
    }
    Ok(())
}

fn dialogue_pulse(tick: u32, flags: Option<u32>, message: Option<u32>) -> bool {
    (420..900).contains(&tick)
        && tick.is_multiple_of(30)
        && flags.is_some_and(|f| f & 0x880000 == 0x880000)
        && message.is_some_and(|p| p != 0)
}

fn result_message(base: usize) -> Option<u32> {
    crate::observe::word(&LocalMemory, base + 0x1d1a50)
        .filter(|p| *p != 0)
        .and_then(|owner| crate::observe::word(&LocalMemory, (owner as usize).checked_add(0x310)?))
        .filter(|p| *p != 0)
}

fn selection_tasks(base: usize) -> Option<Vec<(u32, usize, usize)>> {
    let app = crate::observe::word(&LocalMemory, base + layout::APP_ROOT)?;
    update_tasks(&LocalMemory, app as usize)
}

pub(super) fn return_to_menu(base: usize, tick: u32, winner: usize) -> Result<()> {
    if tick == 0 {
        let restore = MENU.with_borrow(|m| m.last.filter(|s| s.ready == [true; 2]).map(|s| s.picks));
        MENU.set(Menu {
            returned: true,
            restore,
            ..Menu::default()
        });
        hud::overlay(vec![
            "Returning to character select   F10: end session".into(),
        ]);
    }
    if focused_keys(&[(0x79, 1)]) != 0 {
        MENU.with_borrow_mut(|m| m.leave = true);
        hud::overlay(vec!["Ending session after victory".into()]);
    }
    let root = crate::observe::word(&LocalMemory, base + layout::ROUND_ROOT);
    let menu = menu_state(&LocalMemory, base);
    let mut inputs = [0; 2];
    if root == Some(0)
        && matches!(menu, Some((11, _, 19 | 999, 2, 0, 0, 0)))
        && network::stage_gone(base)
        && let Ok(state) = read_state(base, [0; 2])
    {
        report(json!({"event":"returned_selection","tick":tick,"menu":menu,"state":state}));
        network::rematch(
            base,
            TRACKED.get().ok_or("missing allocation registry")?,
            MENU.with_borrow(|m| m.leave),
        )?;
        // The return path can reuse existing selectors instead of calling
        // their constructors. Both cursors have just been read and validated.
        MENU.with_borrow_mut(|m| m.initialized = [true; 2]);
        hud::overlay(Vec::new());
        AUTO_MENU.store(true, Ordering::Relaxed);
    } else if tick >= 900 {
        report(json!({"event":"selection_tasks","tasks":selection_tasks(base)}));
        report(
            json!({"event":"rematch_timeout","menu":menu,"root":root,"stage_gone":network::stage_gone(base)}),
        );
        return Err("character select did not return after match point");
    } else if menu.is_none()
        && let Some(root) = root.filter(|p| *p != 0)
    {
        let flags = (root as usize)
            .checked_add(layout::ROUND_FLAGS)
            .and_then(|a| crate::observe::word(&LocalMemory, a));
        if dialogue_pulse(tick, flags, result_message(base)) {
            inputs[winner] = 1;
        }
    }
    inject(base, inputs)
}

// Observe the native result path without accepting a default menu choice.
// Stay inside the launcher's 30-second archive grace period at normal speed.
#[cfg(feature = "trial-replay")]
pub(super) fn post_match(base: usize, tick: u32, mode: network::ResultProbe) {
    use crate::stage::replay::end;
    use network::ResultProbe;
    let menu = menu_state(&LocalMemory, base);
    let root = crate::observe::word(&LocalMemory, base + layout::ROUND_ROOT);
    let selection = match (root, menu) {
        (Some(0), Some((11, _, 19 | 999, 2, 0, 0, 0))) => read_state(base, [0; 2]).ok(),
        _ => None,
    };
    let read = |offset| {
        let ptr = root.filter(|p| *p != 0)? as usize;
        crate::observe::word(&LocalMemory, ptr + offset)
    };
    let flags = read(layout::ROUND_FLAGS);
    let message = root.filter(|p| *p != 0).and_then(|_| result_message(base));
    let mut inputs = [0; 2];
    if menu.is_none() && flags.is_some_and(|f| f & 0x880000 == 0x880000) {
        match mode {
            ResultProbe::Confirm if tick == 420 => inputs[0] = 1,
            ResultProbe::Dialogue(side) if dialogue_pulse(tick, flags, message) => inputs[side] = 1,
            _ => (),
        }
    }
    // The return path can leave menu +34 at 999 instead of the startup 19.
    // Test actual cursor movement without confirming either pick.
    if tick == 720
        && matches!(mode, ResultProbe::Dialogue(_))
        && let Some(state) = selection
        && let Some((direction, _)) = directions(state.picks[0].character).next()
    {
        inputs[0] = direction;
    }
    if tick.is_multiple_of(30) {
        let script = message.and_then(|p| crate::observe::word(&LocalMemory, p as usize));
        let timer =
            message.and_then(|p| crate::observe::word(&LocalMemory, (p as usize).checked_add(4)?));
        report(
            json!({"event":"post_match_poll","tick":tick,"menu":menu,"root":root,
            "frame":read(layout::ROUND_FRAME),"flags":flags,"inputs":inputs,"script":script,"timer":timer,
            "selection":selection}),
        );
    }
    if tick >= 900 {
        end(Ok(()));
    }
    if let Err(reason) = inject(base, inputs) {
        end(Err(reason));
    }
}

fn valid_count(count: u32, returned: bool) -> bool {
    count == 19 || (returned && count == 999)
}

pub(super) fn poll(base: usize, settings: Settings) -> Result<bool> {
    #[cfg(feature = "trial-replay")]
    let settings = network::selection_settings(settings);
    MENU.with_borrow_mut(|menu| {
        if settings.playback {
            // Include polls before the card selectors exist: menu.tick only
            // advances after both native initialization hooks have fired.
            menu.playback_polls += 1;
            if menu.playback_polls > 1800 {
                return Err("timed out opening replay");
            }
        }
        if menu.done {
            inject(base, [0; 2])?;
            return Ok(true);
        }
        let Some((11, _, count, 2, 0, a, b)) = menu_state(&LocalMemory, base) else {
            if menu.returned {
                return Err("lost returned character selection");
            }
            if menu.tick > 0 {
                return Err("left character select before agreement");
            }
            // Keep physical input from steering automatic navigation.
            inject(base, [0; 2])?;
            return Ok(false);
        };
        if !valid_count(count, menu.returned) {
            if menu.returned || menu.tick > 0 {
                return Err("unexpected character select count");
            }
            inject(base, [0; 2])?;
            return Ok(false);
        }
        if menu.initialized != [true; 2] {
            inject(base, [0; 2])?;
            return Ok(true);
        }
        if menu.tick == 0 && !menu.returned {
            network::remember_menu(base, selection_tasks(base));
            network::trial_cards(base, if settings.playback { settings.picks } else { Pick::DEFAULTS });
        }
        let state = read_state(base, [a, b])?;
        if menu.tick == 0 && menu.returned {
            network::trial_cards(base, state.picks);
        }
        let script_tick = if menu.returned {
            menu.tick.saturating_sub(RESTORE_END)
        } else {
            menu.tick
        };
        if !settings.human && script_tick == 100 && state.ready != [false; 2] {
            return Err("unable to undo scripted selection");
        }
        let input = if settings.playback {
            0
        } else if settings.human {
            let raw = crate::observe::word(&LocalMemory, base + layout::P1_INPUT)
                .ok_or("missing local menu poll")?;
            // TH19 accepts both the local shot binding and menu confirm.
            let shared = crate::observe::word(&LocalMemory,base+layout::P1_INPUT+2*layout::INPUT_BLOCK_LEN).unwrap_or_default();
            let sample = raw as u8 | (shared as u8 & 0xf8) | navigation_keys() | u8::from(raw & 0x80000 != 0);
            if sample != menu.held[settings.seat] && sample != 0 {
                report(json!({"event":"menu_sample","tick":menu.tick,"local":raw & 255,"shared":shared & 255}));
            }
            sample
        } else {
            scripted(script_tick, state, settings)
        };
        if !settings.human && menu.returned && menu.tick == RESTORE_END
            && (menu.restore != Some(state.picks) || state.ready != [false; 2])
        {
            return Err("rematch cursors did not restore before scripted selection");
        }
        let pair = if settings.playback && state.ready != [true; 2] {
            if menu.tick > 360 {
                return Err("could not select recorded characters and cards");
            }
            // Skip manual selection, but let the native cursors and card managers
            // finish initializing before issuing the two confirm edges.
            std::array::from_fn(|i| {
                if state.ready[i] || !menu.tick.is_multiple_of(3) {
                    0
                } else {
                    move_toward(state.picks[i], settings.picks[i]).unwrap_or(1)
                }
            })
        } else {
            network::select(settings, state, input)?
        };
        // Both games already agree on the prior picks. Generate cursor steps
        // after the input queue so a pending press cannot be issued twice.
        let pair = std::array::from_fn(|i| menu.restore_input(i, state, pair[i]));
        // Require a fresh press after entry. Releasing focus while a
        // direction is held must not change the character as well.
        let action = if menu.tick < 30 {
            [0; 2]
        } else {
            std::array::from_fn(|i| {
                let input = pair[i];
                let prior = menu.held[i];
                let tap = menu.focus_tap[i] && input == 0;
                menu.focus_tap[i] = !state.ready[i] && input == 8 && (prior & 8 == 0 || menu.focus_tap[i]);
                if tap && !state.ready[i] {
                    card_step(false)
                } else {
                    buttons(state.picks[i], state.ready[i], input, prior)
                }
            })
        };
        menu.held = pair;
        hud::select(settings.seat, state, menu.tick >= 30);
        if menu.last != Some(state) || action != [0; 2] {
            report(json!({"event":"selection","tick":menu.tick,"state":state,"buttons":action}));
        }
        menu.last = Some(state);
        menu.tick += 1;
        inject(base, action)?;
        if state.ready == [true; 2] {
            if (!settings.human || settings.playback) && state.picks != settings.picks {
                return Err("scripted choices differ from test settings");
            }
            network::trial_cards(base, state.picks);
            network::prepare(base, settings);
            menu.done = true;
        }
        Ok(true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rematch_only_advances_active_dialogue_and_accepts_returned_counts() {
        assert!(valid_count(19, false) && valid_count(19, true));
        assert!(!valid_count(999, false) && valid_count(999, true));
        assert!(!valid_count(20, true));
        assert!(dialogue_pulse(420, Some(0x880000), Some(1)));
        for tick in [390, 421, 900] {
            assert!(!dialogue_pulse(tick, Some(0x880000), Some(1)));
        }
        assert!(!dialogue_pulse(450, Some(0x880000), None));
        assert!(!dialogue_pulse(450, Some(0x800000), Some(1)));
    }

    #[test]
    fn rematch_restores_every_pick_without_confirming() {
        for seat in 0..2 {
            for character in 0..GRID.len() as u8 {
                for card in 0..Pick::CARD_COUNT {
                    let target = Pick { character, card };
                    let mut menu = Menu {
                        restore: Some([target; 2]),
                        ..Menu::default()
                    };
                    let mut state = Selection { picks: Pick::DEFAULTS, ready: [false; 2] };
                    for tick in 0..RESTORE_END {
                        menu.tick = tick;
                        let key = menu.restore_input(seat, state, 0);
                        let pick = &mut state.picks[seat];
                        assert_eq!(buttons(*pick, false, key, menu.held[seat]), key);
                        menu.held[seat] = key;
                        match key {
                            0 => (),
                            72 => pick.card = (pick.card + Pick::CARD_COUNT - 1) % Pick::CARD_COUNT,
                            136 => pick.card = (pick.card + 1) % Pick::CARD_COUNT,
                            16 | 32 | 64 | 128 => {
                                pick.character = GRID[pick.character as usize][key.trailing_zeros() as usize - 4];
                            }
                            _ => panic!("unexpected rematch button {key}"),
                        }
                    }
                    assert_eq!(state.picks[seat], target);
                    assert!(menu.restored_or_cancelled[seat]);
                }
            }
        }
    }

    #[test]
    fn physical_navigation_cancels_rematch_restore() {
        let mut menu = Menu {
            restore: Some([Pick::DEFAULTS[1], Pick::DEFAULTS[0]]),
            tick: 30,
            ..Menu::default()
        };
        let state = Selection { picks: Pick::DEFAULTS, ready: [false; 2] };
        assert_eq!(menu.restore_input(0, state, 32), 32);
        assert_eq!(menu.restore_input(0, state, 0), 0);
        assert_ne!(menu.restore_input(1, state, 0), 0);
    }

    #[test]
    fn either_player_can_reach_every_fighter_without_entering_slot_19() {
        for start in Pick::DEFAULTS {
            for target in 0..GRID.len() as u8 {
                let mut pick = start;
                for _ in 0..GRID.len() {
                    if pick.character == target {
                        break;
                    }
                    let key = scripted_direction(pick.character, target);
                    assert_ne!(key, 0);
                    assert_eq!(buttons(pick, false, key, 0), key);
                    pick.character =
                        GRID[pick.character as usize][key.trailing_zeros() as usize - 4];
                    assert!(pick.valid());
                }
                assert_eq!(pick.character, target);
            }
        }
        for (character, key) in [(16, 32), (17, 64), (18, 128)] {
            assert_eq!(buttons(Pick { character, card: 0 }, false, key, 0), 0);
        }
    }

    #[test]
    fn character_and_card_edges_stay_in_supported_range() {
        let first = Pick::DEFAULTS[0];
        let last = Pick {
            character: 1,
            card: Pick::CARD_COUNT - 1,
        };
        for input in 0..=255 {
            if input & 8 != 0 {
                assert_eq!(
                    buttons(first, false, input, 0),
                    buttons(last, false, input, 0)
                );
            }
            assert_eq!(buttons(first, false, input, input), 0);
        }
        assert_eq!(buttons(first, false, 128, 136), 0);
        assert_eq!(buttons(last, true, 4, 0), 4);
        assert_eq!(buttons(last, false, 4, 0), 0);
        assert_eq!(buttons(first, false, 72, 0), 72);
        assert_eq!(buttons(last, false, 136, 0), 136);
        for key in [16, 32, 64, 128] {
            assert_eq!(buttons(first, false, key, 0), key);
            assert_eq!(buttons(last, false, key, 0), key);
        }
    }
}
