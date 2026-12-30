//! Steam replay adapter. The private trial delegates its GGRS seat to
//! the local launcher. Checkpoints stay in the game process.
use super::*;
use crate::bridge::{Decision, Pick, ROUND_LIMIT, Request, TEST_TICKS};
use crate::input::InputBlock;
use crate::netlab::{
    BASE_RTT_MS, Match, Script, Stats, TAIL,
    pair::{PIPELINE, Pair, Wire, valid_seed},
};
use sha2::{Digest, Sha256};
use std::net::{Ipv4Addr, TcpListener};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Settings {
    pub playback: bool,
    pub picks: [Pick; 2],
    pub delay: Option<u8>,
    pub human: bool,
    pub seat: usize,
    pub audit: bool,
    pub script: Script,
    pub seed: Option<[u32; 4]>,
    pub reference: bool,
    pub pair: Option<(u16, u128)>,
    pub bridge: Option<(u16, u128)>,
}

pub(crate) static P1_RECORDING: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
// Only title-menu launches negotiate the seat after native startup.
pub(crate) static LOBBY_SETTINGS: std::sync::OnceLock<Settings> = std::sync::OnceLock::new();
impl Settings {
    // The stage has populated its wave table by frame 90. Waiting until
    // the legacy lab boundary leaves both players stuck through the opening.
    // Keep existing offline tapes aligned with their original start.
    pub(crate) fn first_frame(self) -> u32 {
        if self.bridge.is_some() { 90 } else { 420 }
    }
    pub(crate) fn records_duel(self) -> bool {
        self.reference && matches!(self.script, Script::Duel(_))
    }
}

// C3 and C4 cut-ins can also be triggered by chains, with no change
// to either player's controls. Never infer a hold from the input mask.
fn check_clock(previous: u32, current: u32, logical: u32, recording: bool) -> Result<()> {
    if recording {
        if !matches!(current.checked_sub(previous), Some(0 | 1)) {
            return Err("invalid recording clock");
        }
    } else if !matches!(current.checked_sub(previous), Some(0 | 1)) || current > logical {
        return Err("unsupported round clock transition during rollback");
    }
    Ok(())
}

#[cfg(feature = "trial-replay")]
fn damage_rewinds(index: usize) -> Result<usize> {
    static INDICES: std::sync::OnceLock<Result<[Option<usize>; 2]>> = std::sync::OnceLock::new();
    let [hits, births] = (*INDICES.get_or_init(|| {
        let read = |name| match std::env::var(name) {
            Ok(value) => value
                .parse()
                .map(Some)
                .map_err(|_| "invalid damage rewind index"),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(_) => Err("invalid damage rewind index"),
        };
        Ok([
            read("PRISMARINE_DAMAGE_REWIND")?,
            read("PRISMARINE_DAMAGE_RECONSTRUCT")?,
        ])
    }))?;
    match (hits == Some(index), births == Some(index)) {
        (true, true) => Err("damage probes need distinct indices"),
        (true, false) => Ok(1),
        (false, true) => Ok(2),
        _ => Ok(0),
    }
}

// Only the developer adapter can substitute an archived trial for both bots.
#[cfg(feature = "trial-replay")]
#[derive(serde::Deserialize)]
struct Recording {
    seed: [u32; 4],
    inputs: Vec<[u8; 2]>,
    victory: Vec<u8>,
}

#[cfg(feature = "trial-replay")]
#[derive(serde::Deserialize)]
struct RecordedMatch {
    picks: [Pick; 2],
    rounds: Vec<Recording>,
}

#[cfg(feature = "trial-replay")]
static SESSION: std::sync::OnceLock<Vec<RecordedMatch>> = std::sync::OnceLock::new();

#[cfg(feature = "trial-replay")]
fn valid_rounds(rounds: &[Recording]) -> bool {
    (1..=3).contains(&rounds.len())
        && rounds.iter().all(|r| {
            valid_seed(r.seed)
                && !r.inputs.is_empty()
                && r.inputs.len() <= ROUND_LIMIT + 18
                && r.victory.iter().all(|v| v & !crate::bridge::MOVEMENT == 0)
        })
}

#[cfg(feature = "trial-replay")]
fn current_recording() -> Option<&'static RecordedMatch> {
    let matches = SESSION.get()?;
    // Character selection starts before the first bridge handshake.
    let index = MATCH_NUMBER.get().unwrap_or(1) as usize - 1;
    Some(
        matches
            .get(index)
            .unwrap_or_else(|| end(Err("missing session match"))),
    )
}

#[cfg(feature = "trial-replay")]
pub(crate) fn selection_settings(mut settings: Settings) -> Settings {
    if !settings.human
        && settings.bridge.is_some()
        && settings.delay == Some(0)
        && settings.script.ticks() == ROUND_LIMIT
        && std::env::var("PRISMARINE_REPLAY_SESSION").as_deref() == Ok("1")
    {
        SESSION.get_or_init(|| {
            let matches: Vec<RecordedMatch> = std::env::var_os("PRISMARINE_TRIAL_REPLAY")
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_else(|| end(Err("invalid session recording")));
            if matches.first().map(|m| m.picks) != Some(settings.picks)
                || matches
                    .iter()
                    .any(|m| !m.picks.into_iter().all(Pick::valid) || !valid_rounds(&m.rounds))
            {
                end(Err("invalid session choices or rounds"));
            }
            matches
        });
        settings.picks = current_recording().unwrap().picks;
    }
    settings
}

#[cfg(feature = "trial-replay")]
fn archived_round(settings: Settings, round: u8) -> Option<&'static Recording> {
    let delayed = settings.delay == Some(1) && settings.script.ticks() == ROUND_LIMIT;
    if settings.human || settings.bridge.is_none() || !(settings.delay == Some(0) || delayed) {
        return None;
    }
    if let Some(recording) = current_recording() {
        return Some(
            recording
                .rounds
                .get(usize::from(round - 1))
                .unwrap_or_else(|| end(Err("missing session round"))),
        );
    }
    static DATA: std::sync::OnceLock<Vec<Recording>> = std::sync::OnceLock::new();
    let data = DATA.get_or_init(|| {
        let Some(path) = std::env::var_os("PRISMARINE_TRIAL_REPLAY") else {
            return vec![];
        };
        let rounds: Vec<Recording> = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| end(Err("invalid local trial recording")));
        if !valid_rounds(&rounds) {
            end(Err("invalid local trial rounds"));
        }
        if delayed
            && (std::env::var("PRISMARINE_REPLAY_PROFILE").as_deref() != Ok("1")
                || rounds.len() != 1
                || rounds[0].inputs[0] != [0, 0]
                || !rounds[0].victory.is_empty())
        {
            end(Err(
                "delayed replay requires one neutral-start profile prefix",
            ));
        }
        rounds
    });
    data.get(usize::from(round - 1))
}

#[cfg(feature = "trial-replay")]
pub(super) fn start_profile(settings: Settings, round: u8) {
    if std::env::var("PRISMARINE_REPLAY_PROFILE").as_deref() == Ok("1")
        && archived_round(settings, round).is_some()
    {
        if settings.audit
            || crate::native::tracing_damage()
            || std::env::var("PRISMARINE_REPLAY_UNCAPPED").as_deref() == Ok("1")
        {
            end(Err(
                "profiling requires paced single-pass playback without damage probes",
            ));
        }
        profile::begin(round);
    }
}

#[cfg(feature = "trial-replay")]
fn recorded_seed(base: usize, settings: Settings, round: u8) {
    if let Some(tape) = archived_round(settings, round) {
        for (rva, value) in layout::RNG_WORDS.into_iter().zip(tape.seed) {
            // SAFETY: Same verified RNG globals used for guest initialization.
            unsafe { ((base + rva) as *mut u32).write_volatile(value) };
        }
    }
}

static LISTENER: Mutex<Option<TcpListener>> = Mutex::new(None);
static WIRE: Mutex<Option<Wire>> = Mutex::new(None);

pub(crate) fn listen() -> Result<u16> {
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| "no loopback listener")?;
    let port = listener
        .local_addr()
        .map_err(|_| "listener has no port")?
        .port();
    *LISTENER.lock().map_err(|_| "listener unavailable")? = Some(listener);
    Ok(port)
}

pub(crate) struct Config<'a> {
    pub picks: Option<[Pick; 2]>,
    pub delay: Option<u8>,
    pub p1: Option<Vec<u8>>,
    pub human: bool,
    pub tape: Option<Vec<[u32; 2]>>,
    pub mode: &'a str,
    pub script: Script,
    pub seed: Option<[u32; 4]>,
    pub pair: Option<(u16, u128)>,
    pub bridge: Option<(u16, u128)>,
}

pub(crate) fn parse_marker(text: &str) -> Option<Config<'_>> {
    let mut lines = text.lines();
    let mode = lines.next()?;
    let mut config = Config {
        picks: None,
        delay: None,
        mode,
        human: false,
        p1: None,
        tape: None,
        script: Script::Short,
        seed: None,
        pair: None,
        bridge: None,
    };
    for line in lines {
        if !matches!(
            mode,
            "offline-host-auto"
                | "offline-guest-auto"
                | "offline-guest-single-auto"
                | "offline-host-single-auto"
                | "offline-reference-auto"
        ) {
            return None;
        }
        if line == "human" && !config.human {
            config.human = true;
        } else if line == "long" && config.script == Script::Short {
            config.script = Script::Long;
        } else if let Some(raw) = line
            .strip_prefix("duel=")
            .or_else(|| line.strip_prefix("live="))
        {
            if config.script != Script::Short {
                return None;
            }
            let ticks = raw.parse().ok()?;
            if !((300..=18000).contains(&ticks)
                || line.starts_with("live=") && ticks == ROUND_LIMIT)
            {
                return None;
            }
            config.script = if line.starts_with("live=") {
                Script::Live(ticks)
            } else {
                Script::Duel(ticks)
            };
        } else if let Some(raw) = line.strip_prefix("p1=") {
            let Script::Duel(ticks) = config.script else {
                return None;
            };
            if !config.human || config.p1.is_some() || raw.len() > ticks * 4 + 1 {
                return None;
            }
            let buttons: Vec<u8> = serde_json::from_str(raw).ok()?;
            if buttons.is_empty() || buttons.len() > ticks {
                return None;
            }
            config.p1 = Some(buttons);
        } else if let Some(raw) = line.strip_prefix("tape=") {
            let Script::Duel(ticks) = config.script else {
                return None;
            };
            if config.tape.is_some() || raw.len() > ticks * 12 {
                return None;
            }
            let inputs: Vec<[u32; 2]> = serde_json::from_str(raw).ok()?;
            if inputs.len() != ticks || inputs.iter().flatten().any(|v| *v > 255) {
                return None;
            }
            config.tape = Some(inputs);
        } else if let Some(raw) = line.strip_prefix("picks=") {
            let picks: [Pick; 2] = serde_json::from_str(raw).ok()?;
            if !picks.into_iter().all(Pick::valid) || config.picks.replace(picks).is_some() {
                return None;
            }
        } else if let Some(raw) = line.strip_prefix("bridge=") {
            let (port, key) = raw.split_once(',')?;
            let port = port.parse::<u16>().ok()?;
            if port == 0
                || config.bridge.is_some()
                || key.len() != 32
                || !key.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return None;
            }
            config.bridge = Some((port, u128::from_str_radix(key, 16).ok()?));
        } else if let Some(raw) = line.strip_prefix("delay=") {
            let delay = raw.parse::<u8>().ok()?;
            if delay > prismarine_rollback::MAX_DELAY || config.delay.replace(delay).is_some() {
                return None;
            }
        } else if let Some(raw) = line.strip_prefix("seed=") {
            if config.seed.is_some() {
                return None;
            }
            let seed = serde_json::from_str(raw).ok()?;
            if !valid_seed(seed) {
                return None;
            }
            config.seed = Some(seed);
        } else {
            let (port, key) = line.strip_prefix("pair=")?.split_once(',')?;
            let port = port.parse::<u16>().ok()?;
            if config.pair.is_some()
                || key.len() != 32
                || !key.bytes().all(|b| b.is_ascii_hexdigit())
                || mode == "offline-reference-auto"
                || (port == 0) != mode.starts_with("offline-host")
            {
                return None;
            }
            config.pair = Some((port, u128::from_str_radix(key, 16).ok()?));
        }
    }
    if config.pair.is_some() && config.seed.is_some() && mode.starts_with("offline-guest") {
        return None;
    }
    if matches!(config.script, Script::Duel(_))
        && ((config.seed.is_none() && !mode.starts_with("offline-guest"))
            || (mode != "offline-reference-auto" && config.tape.is_none()))
    {
        return None;
    }
    let live = matches!(config.script, Script::Live(_));
    if config.delay.is_some()
        && !(live || (mode == "offline-reference-auto" && config.tape.is_some()))
    {
        return None;
    }
    if config.bridge.is_some()
        && (!live
            || config.delay.is_none()
            || config.pair.is_some()
            || config.seed.is_some()
            || !matches!(
                mode,
                "offline-host-single-auto" | "offline-guest-single-auto"
            ))
    {
        return None;
    }
    if (config.script == Script::Live(ROUND_LIMIT) || config.picks.is_some())
        && config.bridge.is_none()
    {
        return None;
    }
    if live && config.pair.is_none() && config.bridge.is_none() {
        return None;
    }
    if config.human
        && !(live
            || (mode == "offline-reference-auto"
                && matches!(config.script, Script::Duel(_))
                && config.tape.is_none()))
    {
        return None;
    }
    Some(config)
}

pub(crate) fn select(
    settings: Settings,
    state: crate::bridge::Selection,
    input: u8,
) -> Result<[u8; 2]> {
    let (port, token) = settings.bridge.ok_or("missing selection bridge")?;
    let mut lock = WIRE.lock().map_err(|_| "lost launcher socket")?;
    if lock.is_none() {
        let allow = settings.human && !settings.playback && settings.script.ticks() == ROUND_LIMIT;
        #[cfg(feature = "trial-replay")]
        let allow = allow || SESSION.get().is_some();
        let (wire, persistent) = Wire::trial(port, token, allow)?;
        #[cfg(feature = "trial-replay")]
        if !persistent && SESSION.get().is_some() {
            return Err("launcher did not negotiate session playback");
        }
        MATCH_NUMBER.set(persistent.then_some(1));
        *lock = Some(wire);
    }
    let wire = lock.as_mut().ok_or("missing menu wire")?;
    if state.ready == [true; 2] {
        wire.send(&Request::Selected(state.picks))?;
        if wire.receive::<[Pick; 2]>()? != state.picks
            || SELECTED.replace(Some(state.picks)).is_some()
        {
            return Err("incorrect character select agreement");
        }
        Ok([0; 2])
    } else {
        wire.send(&Request::Select(state, input))?;
        wire.receive()
    }
}

fn join(settings: Settings, before: [u32; 4]) -> Result<[u32; 4]> {
    if settings.bridge.is_some() {
        let mut lock = WIRE.lock().map_err(|_| "lost launcher socket")?;
        let wire = lock.as_mut().ok_or("missing selection handshake")?;
        wire.send(&Request::Seed(before))?;
        let seed = wire.receive()?;
        if !valid_seed(seed) || (settings.seat == 0 && before != seed) {
            return Err("launcher seed rejected");
        }
        return Ok(seed);
    }
    let proposed = settings.seed.unwrap_or(before);
    let Some((port, token)) = settings.pair else {
        return Ok(proposed);
    };
    let listener = LISTENER.lock().map_err(|_| "lost listener")?.take();
    if listener.is_some() != (settings.seat == 0) {
        return Err("wrong paired role");
    }
    let mut wire = Wire::connect(listener, port, token)?;
    let seed = wire.round(settings.seat == 0, proposed)?;
    *WIRE.lock().map_err(|_| "lost paired socket")? = Some(wire);
    Ok(seed)
}

fn write_rules(base: usize, rules: crate::versus::Rules) {
    let words = rules.encode().expect("validated rules");
    for (offset, value) in crate::versus::RULE_WORDS.into_iter().zip(words).skip(1) {
        // SAFETY: Only the active v1.10c Versus block. Persisted menu
        // settings are a separate allocation. TH19 sets the difficulty.
        unsafe { ((base + offset) as *mut u32).write_volatile(value) };
    }
}

pub(crate) fn trial_rules(base: usize) {
    write_rules(base, crate::versus::Rules::default());
}

pub(crate) fn trial_cards(base: usize, picks: [Pick; 2]) {
    if crate::versus::Rules::read(&crate::native::LocalMemory, base)
        != Some(crate::versus::Rules::default())
    {
        end(Err("trial rules changed entering character selection"));
    }
    for (side, pick) in picks.iter().enumerate() {
        // SAFETY: The same active card indices read in World::read. Do
        // not edit the saved VS profile or its card selection history.
        let addr = base + layout::VERSUS_GLOBALS + side * 0xc8 + 0x94;
        unsafe { (addr as *mut u32).write_volatile(pick.card.into()) };
    }
}

// Called on the final scripted Human vs Human selection poll, before
// TH19 constructs either player's stage or shuffles the wave choices.
pub(crate) fn prepare(base: usize, settings: Settings) {
    if START.get().is_some() {
        return;
    }
    let memory = &crate::native::LocalMemory;
    if settings.script.is_duel() && settings.bridge.is_none() {
        let Some(mut rules) = crate::versus::Rules::read(memory, base) else {
            end(Err("missing duel rules"))
        };
        rules.minutes = 5;
        rules.lives = [2; 2];
        write_rules(base, rules);
    }
    if settings.playback {
        let prior = WIRE
            .lock()
            .ok()
            .and_then(|mut w| w.as_mut()?.receive::<Option<[u32; 2]>>().ok())
            .unwrap_or_else(|| end(Err("missing replay counters")));
        if let Some(ids) = prior {
            if !crate::bridge::valid_replay_counters(ids) || !stage_gone(base) {
                end(Err("invalid replay rematch boundary"));
            }
            if let Err(reason) = restore_enemy_ids(memory, base, ids) {
                end(Err(reason));
            }
        }
    }
    #[cfg(feature = "trial-replay")]
    recorded_seed(base, settings, 1);
    let Some(before) = Round::rng(memory, base) else {
        end(Err("missing initial RNG"))
    };
    let seed = match join(settings, before) {
        Ok(seed) => seed,
        Err(reason) => end(Err(reason)),
    };
    if settings.seed.is_some()
        || (settings.pair.is_some() || settings.bridge.is_some()) && settings.seat == 1
    {
        for (rva, value) in layout::RNG_WORDS.into_iter().zip(seed) {
            // SAFETY: Four aligned image globals of verified v1.10c.
            // No address or offset comes from the other game.
            unsafe { ((base + rva) as *mut u32).write_volatile(value) };
        }
    }
    if Round::rng(memory, base) != Some(seed) || START.replace(Some(seed)).is_some() {
        end(Err("failed to initialize round RNG"));
    }
    LOADING_TRIAL.set(settings.bridge.is_some());
    if settings.bridge.is_some()
        && let Some(delay) = settings.delay
    {
        crate::native::hud::start(settings.seat, delay);
    }
}

#[cfg(feature = "trial-replay")]
#[derive(Clone, Copy)]
pub(crate) enum ResultProbe {
    Neutral,
    Confirm,
    Dialogue(usize),
}

struct Pending {
    human: bool,
    prior: Poll,
    words: [u32; 2],
}
thread_local! {
    // Selection, seed and Run belong to the same native update thread.
    static START: std::cell::Cell<Option<[u32; 4]>> = const { std::cell::Cell::new(None) };
    static SELECTED: std::cell::Cell<Option<[Pick; 2]>> = const { std::cell::Cell::new(None) };
    static MATCH_NUMBER: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    static RETURNING: std::cell::Cell<Option<(u32, usize)>> = const { std::cell::Cell::new(None) };
    static DESYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static VICTORY: std::cell::Cell<Option<(usize, u8, crate::bridge::Score)>> = const {std::cell::Cell::new(None)};
    static LOADING_TRIAL: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
    static BETWEEN: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
    #[cfg(feature = "trial-replay")]
    static POST_MATCH: std::cell::Cell<Option<(u32, ResultProbe)>> = const {std::cell::Cell::new(None)};
    #[cfg(feature = "trial-replay")]
    static UNCAPPED: std::cell::Cell<Option<bool>> = const {std::cell::Cell::new(None)};
    // Sample the real device poll for the next simulation tick. This
    // gives P1 the same one-frame delay as the replay and logs exactly
    // the pair sent through the normal device and gameplay clocks.
    static HUMAN_INPUT: std::cell::Cell<u32> = const {std::cell::Cell::new(0)};
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

// Keep the last physical sample available for GO while the device blocks
// themselves stay neutral until the initial state has been compared.
pub(crate) fn sample_p1(base: usize) {
    let Some(buttons) = word(&crate::native::LocalMemory, base + layout::P1_INPUT) else {
        end(Err("missing P1 poll"))
    };
    HUMAN_INPUT.set(buttons & 255);
}

// A round root can exist before human_versus accepts its flags. Keep
// local movement out of the baseline even on those transition polls.
pub(crate) fn loading_trial() -> bool {
    LOADING_TRIAL.get()
}

#[cfg(feature = "trial-replay")]
pub(crate) fn uncapped_poll() -> bool {
    let Some(reported) = UNCAPPED.get() else {
        return false;
    };
    if !reported {
        report(json!({"event":"replay_uncapped","loop":"b5fe0"}));
        UNCAPPED.set(Some(true));
    }
    true
}

#[cfg(feature = "trial-replay")]
pub(crate) fn post_match_poll() -> Option<(u32, ResultProbe)> {
    let (tick, mode) = POST_MATCH.get()?;
    POST_MATCH.set(Some((tick + 1, mode)));
    Some((tick, mode))
}

pub(crate) fn returning() -> bool {
    RETURNING.get().is_some()
}

pub(crate) fn return_poll() -> Option<(u32, usize)> {
    let (tick, winner) = RETURNING.get()?;
    RETURNING.set(Some((tick + 1, winner)));
    Some((tick, winner))
}

impl Run {
    fn completed_match(&self) -> Result<[u32; 2]> {
        if !self.score.complete()
            || self.network.is_some()
            || self.next_seed.is_some()
            || !self.history.frames.is_empty()
            || !self.births.is_empty()
            || !self.tasks.is_empty()
            || !between_rounds()
            || loading_trial()
            || VICTORY.get().is_some()
            || PENDING.with_borrow(Option::is_some)
            || DESYNC.get()
            || !retire::idle()
            || START.get().is_none()
            || SELECTED.get().is_none()
            || RETURNING.get().is_none()
        {
            return Err("unfinished rollback at match boundary");
        }
        self.knockout_ids.ok_or("missing final enemy IDs")
    }
}

type MenuTasks = Vec<(u32, usize, usize)>;
thread_local! {
    static INITIAL_MENU: RefCell<Option<MenuTasks>> = const { RefCell::new(None) };
}

// The selectors and menu are reconstructed. The priority 26 and 40
// managers, however, already exist before game one and survive teardown.
fn menu_signature(base: usize, mut tasks: MenuTasks) -> Option<MenuTasks> {
    if tasks.len() >= crate::observe::UPDATE_TASK_LIMIT || !tasks.iter().any(|t| t.0 == 11) {
        return None;
    }
    for (priority, callback, argument) in &mut tasks {
        if let Some((_, expected, _, _, _)) = MANAGERS.iter().find(|m| *callback == base + m.2)
            && (!matches!(*priority, 26 | 40) || priority != expected || *argument == 0)
        {
            return None;
        }
        if matches!(*priority, 10 | 11) {
            *argument = 0;
        }
    }
    Some(tasks)
}

pub(crate) fn remember_menu(base: usize, tasks: Option<MenuTasks>) {
    INITIAL_MENU.set(tasks.and_then(|tasks| menu_signature(base, tasks)));
}

fn stage_tasks_gone(base: usize, tasks: MenuTasks) -> bool {
    INITIAL_MENU.with_borrow(|initial| {
        initial.is_some() && menu_signature(base, tasks).as_ref() == initial.as_ref()
    })
}

// The character menu and the last stage tasks can overlap for a poll.
pub(crate) fn stage_gone(base: usize) -> bool {
    let memory = &crate::native::LocalMemory;
    word(memory, base + layout::ROUND_ROOT) == Some(0)
        && word(memory, base + layout::APP_ROOT)
            .and_then(|app| update_tasks(memory, app as usize))
            .is_some_and(|tasks| stage_tasks_gone(base, tasks))
}

// Only called from the returned unready Versus menu, before any new input.
pub(crate) fn rematch(base: usize, registry: &Mutex<Allocations>, leave: bool) -> Result<()> {
    let memory = &crate::native::LocalMemory;
    let next = MATCH_NUMBER
        .get()
        .and_then(|n| n.checked_add(1))
        .ok_or("invalid match number")?;
    let (score, ids) = RUN.with_borrow(|run| (run.score, run.completed_match()));
    let ids = ids?;

    #[cfg(feature = "trial-replay")]
    let leave = leave
        || SESSION
            .get()
            .is_some_and(|matches| next as usize > matches.len());
    let (discarded, bytes) = spawns::match_boundary()?;
    #[cfg(feature = "enemy-arena")]
    let retained = registry
        .lock()
        .map_err(|_| "missing rematch registry")?
        .rematch_enemies(spawns::discarded)?;
    #[cfg(not(feature = "enemy-arena"))]
    let retained = {
        let _ = registry;
        0
    };
    report(
        json!({"event":"rematch_ready","next":next,"score":score,"leave":leave,
        "discarded":discarded,"discarded_bytes":bytes,"retained_enemies":retained,"enemy_ids":ids}),
    );
    let mut lock = WIRE.lock().map_err(|_| "lost launcher socket")?;
    let wire = lock.as_mut().ok_or("missing rematch connection")?;
    wire.send(&if leave {
        Request::Leave(score)
    } else {
        Request::Rematch(next, score)
    })?;
    match wire.receive::<u32>()? {
        0 => end(Ok(())),
        n if !leave && n == next => (),
        _ => return Err("incorrect rematch agreement"),
    }
    // Both games can have simulated different suffixes past the final hit.
    // As for a round reset, carry only the confirmed enemy counters forward.
    if !stage_gone(base) {
        return Err("stage changed during rematch agreement");
    }
    restore_enemy_ids(memory, base, ids)?;
    begin_match(next);
    report(json!({"event":"match_begin","match":next}));
    Ok(())
}

fn begin_match(next: u32) {
    RUN.set(Run::default());
    START.set(None);
    SELECTED.set(None);
    HUMAN_INPUT.set(0);
    BETWEEN.set(false);
    RETURNING.set(None);
    MATCH_NUMBER.set(Some(next));
}

pub(crate) fn between_rounds() -> bool {
    BETWEEN.get()
}

// TH19 starts freeing the defeated player's objects during the animation.
// The score is final and all snapshots have been dropped. Let the native
// dispatcher run the transition, forwarding only movement and focus.
pub(crate) fn victory(base: usize, settings: Settings) -> [u32; 2] {
    use crate::bridge::{MOVEMENT, VICTORY_TICKS};
    let Some((winner, tick, score)) = VICTORY.get() else {
        return [0; 2];
    };
    if tick == VICTORY_TICKS {
        VICTORY.set(None);
        if score.complete() {
            report(json!({"event":"match_complete","score":score}));
            #[cfg(feature = "trial-replay")]
            if archived_round(settings, 1).is_some()
                && let Ok(mode) = std::env::var("PRISMARINE_POST_MATCH")
            {
                let probe = match mode.as_str() {
                    "neutral" => ResultProbe::Neutral,
                    "confirm" => ResultProbe::Confirm,
                    "dialogue" => ResultProbe::Dialogue(winner),
                    _ => end(Err("invalid post-match probe")),
                };
                POST_MATCH.set(Some((0, probe)));
                return [0; 2];
            }
            if let Some(number) = MATCH_NUMBER.get() {
                if DESYNC.get() {
                    end(Err("cannot rematch after desync"));
                }
                report(json!({"event":"replay_end","match":number,"result":{"Ok":null}}));
                RETURNING.set(Some((0, winner)));
                return [0; 2];
            }
            end(Ok(()));
        }
        crate::native::hud::start(settings.seat, settings.delay.unwrap_or_default());
        return [0; 2];
    }
    let input = if settings.playback || settings.seat != winner {
        0
    } else if settings.human {
        HUMAN_INPUT.get() as u8 & MOVEMENT
    } else if tick < VICTORY_TICKS / 2 {
        64
    } else {
        128
    };
    #[cfg(feature = "trial-replay")]
    let input = archived_round(settings, score.round() - 1)
        .and_then(|t| t.victory.get(tick as usize).copied())
        .unwrap_or(input);
    let transfer = || -> Result<u8> {
        let mut lock = WIRE.lock().map_err(|_| "lost launcher socket")?;
        let wire = lock.as_mut().ok_or("missing victory connection")?;
        wire.send(&Request::Victory(tick, input))?;
        wire.receive()
    };
    let mask = match transfer() {
        Ok(mask)
            if mask & !MOVEMENT == 0
                && (settings.playback || winner != settings.seat || input == mask) =>
        {
            mask
        }
        _ => end(Err("victory input transfer failed")),
    };
    let mut words = [0; 2];
    words[winner] = mask.into();
    let memory = &crate::native::LocalMemory;
    let position = word(memory, base + layout::P1_ROOT + winner * 0x3c)
        .filter(|&p| p != 0)
        .map(|p| [0x698, 0x69c].map(|offset| word(memory, p as usize + offset).map(|v| v as i32)));
    report(
        json!({"event":"victory_input","tick":tick,"winner":winner,"mask":mask,"position":position}),
    );
    VICTORY.set(Some((winner, tick + 1, score)));
    crate::native::hud::advance(0, words);
    words
}

pub(crate) fn after_poll(base: usize) {
    let Some(pending) = PENDING.take() else {
        return;
    };
    for (id, (input, previous)) in [
        (layout::P1_INPUT, layout::P1_PREVIOUS),
        (layout::P2_INPUT, layout::P2_PREVIOUS),
    ]
    .into_iter()
    .enumerate()
    {
        let prior = &pending.prior.current[id];
        let mut bytes = [0; layout::INPUT_BLOCK_LEN];
        let memory = &crate::native::LocalMemory;
        if pending.human && id == 0 {
            sample_p1(base);
        }
        if !prior.enabled()
            || !memory.read(base + previous, &mut bytes)
            || InputBlock::decode(&bytes).as_ref() != Some(prior)
            || (!pending.human && word(memory, base + input) != Some(0))
        {
            end(Err(
                "device input changed or manual control during network test",
            ));
        }
        let next = prior.device_poll(pending.words[id]);
        // SAFETY: During the verified poll only these two fixed device
        // blocks are substituted. The normal gameplay task runs next.
        unsafe {
            std::ptr::copy_nonoverlapping(
                next.words().as_ptr(),
                (base + input) as *mut u32,
                next.words().len(),
            );
        }
    }
}

struct Connected {
    wire: Wire,
    submitted: Vec<u32>,
    hashes: Vec<crate::bridge::WorldCheck>,
    confirmed: usize,
    matched: usize,
    wait_us: u64,
}

impl Connected {
    fn start(mut wire: Wire, check: crate::bridge::WorldCheck) -> Result<Self> {
        wire.send(&Request::Ready(check))?;
        if wire.receive::<[u8; 32]>()? != check.digest {
            return Err("launcher rejected initial world");
        }
        Ok(Self {
            wire,
            submitted: Vec::new(),
            hashes: Vec::new(),
            confirmed: 0,
            matched: 0,
            wait_us: 0,
        })
    }

    fn advance(
        &mut self,
        input: u32,
        delay: usize,
        seat: usize,
        playback: bool,
    ) -> Result<crate::netlab::Plan> {
        let frame = self.submitted.len();
        let input = u8::try_from(input).map_err(|_| "invalid local mask")?;
        self.wire.send(&Request::Frame {
            frame,
            input,
            hashes: std::mem::take(&mut self.hashes),
        })?;
        if playback {
            // No predictions or local controls in a replay. The launcher can
            // supply exactly one pair of button bytes, never a correction.
            let next: [u8; 2] = self.wire.receive()?;
            self.submitted.push(0);
            self.confirmed = frame + 1;
            return Ok(crate::netlab::reference_plan(frame, next.map(u32::from)));
        }
        let d: Decision = self.wire.receive()?;
        self.submitted.push(input.into());
        d.validate(&self.submitted, delay, seat, self.confirmed, self.matched)?;
        if let Some((index, ref reason)) = d.warning {
            DESYNC.set(true);
            crate::native::hud::warn(index, reason);
        }
        self.confirmed = d.confirmed;
        self.matched = d.matched;
        self.wait_us = d.wait_us;
        let mut confirmed = [d.matched; 2];
        confirmed[seat] = d.confirmed;
        let mut depths = [0; 2];
        depths[seat] = d.redo.len();
        Ok(crate::netlab::Plan {
            frame,
            confirmed,
            depths,
            redo: d.redo,
            next: d.next,
        })
    }

    fn end(&mut self, winner: Option<u8>) -> Result<usize> {
        self.wire.send(&Request::End {
            winner,
            hashes: std::mem::take(&mut self.hashes),
        })?;
        self.wire.receive()
    }
}

enum Driver {
    Local(Box<Match>),
    Live(Box<Pair>),
    Connected(Connected),
    Reference,
}

pub(super) fn checksum(value: &impl serde::Serialize) -> [u8; 32] {
    // Each world has a full digest and ten tags. Avoid sizing and allocating
    // a separate serialization for every tag on every confirmed update.
    thread_local! {
        static ENCODED: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }
    ENCODED.with_borrow_mut(|bytes| {
        bytes.clear();
        bincode::serialize_into(&mut *bytes, value).expect("fixed world fields");
        Sha256::digest(bytes.as_slice()).into()
    })
}

pub(super) struct Session {
    driver: Driver,
    delay: usize,
    verified: usize,
    start: Round,
    draws: u32,
    poll: Poll,
    native_frame: u32,
    ticks: usize,
    began: Instant,
    last: Instant,
    worlds: world::Confirmations,
}

impl Session {
    pub(super) fn check_next(&self, current: u32, recording: bool) -> Result<()> {
        let logical = self.start.frame + self.ticks as u32;
        if let Err(reason) = check_clock(self.native_frame, current, logical, recording) {
            report(json!({"event":"network_clock_error","frame":logical,
                "native_frame":current,"previous_native_frame":self.native_frame}));
            return Err(reason);
        }
        Ok(())
    }
}

fn restore_enemy_ids(memory: &impl GameMemory, base: usize, ids: [u32; 2]) -> Result<()> {
    for (i, value) in ids.into_iter().enumerate() {
        // SAFETY: These two fixed aligned sequence counters are restored only
        // without a stage, from a confirmed KO or a bounded replay handoff.
        unsafe { ((base + ENEMY_IDS + i * 4) as *mut u32).write_volatile(value) };
    }
    if [0, 4].map(|n| word(memory, base + ENEMY_IDS + n)) != ids.map(Some) {
        return Err("next round enemy ID restore failed");
    }
    Ok(())
}

// The setup worker copies the second RNG at 0x11784e or 0x1178b1.
// It generates all 256 wave-order entries before clearing the loading bit.
pub(crate) fn prepare_next_round(base: usize, settings: Settings) {
    if !between_rounds() {
        end(Err("round reset without confirmed knockout"));
    }
    RUN.with(|cell| {
        let Ok(mut run) = cell.try_borrow_mut() else {
            end(Err("unexpected nested round reset"))
        };
        if run.score.complete() {
            end(Err("unexpected round reset after match point"));
        }
        #[cfg(feature = "trial-replay")]
        {
            let round = run.score.round() - 1;
            crate::native::damage_boundary("after_teardown", round);
            let history_dropped = run.history.frames.is_empty()
                && run.births.is_empty()
                && run.network.is_none()
                && run.knockout_ids.is_some()
                && run.next_seed.is_none();
            if let Err(reason) = crate::native::reclaim_damage(round, history_dropped) {
                end(Err(reason));
            }
        }
        if let Err(reason) = run.seed_next_round(&crate::native::LocalMemory, base, settings) {
            end(Err(reason));
        }
    });
}

impl Run {
    // While results and the next stage load, TH19 owns the dispatcher.
    // Read the raw clock because the active-round flag can still be clear.
    pub(super) fn resume_round(&mut self, memory: &impl GameMemory, base: usize) -> Result<()> {
        self.searched += 1;
        if self.searched > 1000 {
            return Err("timed out waiting for the next round");
        }
        let Some(root) = word(memory, base + layout::ROUND_ROOT).filter(|p| *p != 0) else {
            return Ok(());
        };
        let Some(frame) = word(memory, root as usize + layout::ROUND_FRAME) else {
            return Ok(());
        };
        if frame == 0 || frame > 60 {
            return Ok(());
        }
        let lives =
            [0, 1].map(|side| word(memory, base + layout::VERSUS_GLOBALS + side * 0xc8 + 0x54));
        if lives != [Some(2); 2] {
            return Ok(());
        }
        if frame != 1 || self.next_seed.is_none() {
            return Err("missed next round seed boundary");
        }
        report(
            json!({"event":"round_reset","round":self.score.round(),"score":self.score,
            "seed":self.next_seed,"frame":frame,"transition_ticks":self.searched}),
        );
        #[cfg(feature = "trial-replay")]
        crate::native::damage_boundary("round_start", self.score.round());
        self.searched = 0;
        LOADING_TRIAL.set(true);
        BETWEEN.set(false);
        Ok(())
    }

    fn seed_next_round(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        settings: Settings,
    ) -> Result<()> {
        if self.next_seed.is_some() {
            return Err("duplicate round seed");
        }
        #[cfg(feature = "trial-replay")]
        recorded_seed(base, settings, self.score.round());
        let before = Round::rng(memory, base).ok_or("missing next round RNG")?;
        let mut lock = WIRE.lock().map_err(|_| "lost launcher socket")?;
        let wire = lock.as_mut().ok_or("missing next round bridge")?;
        wire.send(&Request::Seed(before))?;
        let seed: [u32; 4] = wire.receive()?;
        if !valid_seed(seed) || (settings.seat == 0 && seed != before) {
            return Err("invalid next round seed");
        }
        if settings.seat == 1 {
            for (rva, value) in layout::RNG_WORDS.into_iter().zip(seed) {
                // SAFETY: Same four verified globals as the first round.
                unsafe { ((base + rva) as *mut u32).write_volatile(value) };
            }
        }
        if Round::rng(memory, base) != Some(seed) {
            return Err("next round seed write failed");
        }
        // The peers may confirm the same KO after different numbers of
        // speculative ticks. Do not carry those ticks' enemy allocations
        // into the next stage. The old managers are gone at RVA 0x132f94.
        let ids = self
            .knockout_ids
            .take()
            .ok_or("missing confirmed enemy IDs")?;
        let prior_ids = [0, 4].map(|n| word(memory, base + ENEMY_IDS + n));
        restore_enemy_ids(memory, base, ids)?;
        self.next_seed = Some(seed);
        report(
            json!({"event":"round_seed","round":self.score.round(),"before":before,"seed":seed,
                "prior_enemy_ids":prior_ids,"enemy_ids":ids}),
        );
        Ok(())
    }

    pub(super) fn network_update(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        registry: &Mutex<Allocations>,
        settings: Settings,
        capture_start: Instant,
        checkpoint_us: u64,
    ) -> Result<()> {
        let Settings {
            seat,
            audit,
            reference,
            script,
            ..
        } = settings;
        let present = self.history.checkpoint(0)?;
        let now = present.round;
        let draws = crate::native::draw_count();
        let current = capture(present, base, now, self.tasks[1].owner)
            .and_then(|s| s.poll())
            .ok_or("missing live inputs")?;
        if word(present, base + layout::GAME_SPEED) != Some(1.0f32.to_bits()) {
            return Err("unsupported game speed");
        }
        #[cfg(feature = "trial-replay")]
        let archived = archived_round(settings, self.score.round()).map(|t| t.inputs.as_slice());
        #[cfg(not(feature = "trial-replay"))]
        let archived: Option<&[[u8; 2]]> = None;
        // The tape contains applied pairs, not submissions. GGRS supplies the
        // initial neutral(s); keep 120 neutral updates and the drain identical.
        let applied_limit = archived.map_or(script.ticks(), |inputs| inputs.len() + 120);
        let limit = applied_limit - archived.map_or(0, |_| usize::from(settings.delay.unwrap()));
        if self.network.is_none() {
            LOADING_TRIAL.set(false);
            if settings.playback {
                crate::native::hud::playback_started();
            }
            #[cfg(feature = "trial-replay")]
            UNCAPPED.set(archived.map(|_| false));
            let delay = usize::from(settings.delay.unwrap_or_else(|| {
                prismarine_rollback::recommended_delay(std::time::Duration::from_millis(
                    BASE_RTT_MS,
                ))
            }));
            if settings.seed.is_some() && START.get() != settings.seed {
                return Err("missed round seed boundary");
            }
            let rules = crate::versus::Rules::read(memory, base).ok_or("unsupported rules")?;
            let duel = script.is_duel();
            if duel && (rules.minutes != 5 || rules.lives != [2; 2] || rules.difficulty != 3) {
                return Err("wrong duel rules");
            }
            if settings.bridge.is_some()
                && (rules != crate::versus::Rules::default() || now.frame != settings.first_frame())
            {
                return Err("unexpected trial settings or late start");
            }
            let initial = world::World::read(present, base)?;
            let picks = SELECTED.get();
            let cards = if settings.bridge.is_some() {
                Some(initial.starting_cards(memory, base, picks.ok_or("missing in-game picks")?)?)
            } else {
                None
            };
            let seed = self.next_seed.or_else(|| START.get());
            report(
                json!({"event":"network_start","round":self.score.round(),"score":self.score,"frame":now.frame,"seat":seat,"bridge":settings.bridge.is_some(),"base_rtt_ms":settings.bridge.is_none().then_some(BASE_RTT_MS),
                "replay_profile":crate::bridge::NATIVE_REPLAY_PROFILE,
                "recorded_ms":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64),
                "seed":seed,"seed_override":settings.seed.is_some() || ((settings.pair.is_some() || settings.bridge.is_some()) && seat==1),
                "paired":settings.pair.is_some(),"pipeline":if settings.pair.is_some() {PIPELINE} else {0},"reference":reference,
                "rules":rules,"picks":picks,"equipped_cards":cards,"initial":initial,"duel":duel,"live_pair":matches!(script,Script::Live(_)),"human_p1":settings.human,"recorded_p1_ticks":P1_RECORDING.get().map(Vec::len),"tape":crate::netlab::TAPE.get(),
                "delay":delay,"ticks":limit,"single_pass":!audit,"enemy_ids":initial.enemy_ids}),
            );
            let driver = if settings.pair.is_some() || settings.bridge.is_some() {
                let wire = WIRE
                    .lock()
                    .map_err(|_| "paired socket unavailable")?
                    .take()
                    .ok_or("missed paired round handshake")?;
                let seed = seed.ok_or("unseeded paired game")?;
                let digest = checksum(&(
                    seed,
                    rules,
                    limit,
                    matches!(script, Script::Live(_)),
                    settings.human,
                    delay,
                    audit,
                    &initial,
                    crate::netlab::TAPE.get(),
                ));
                if settings.bridge.is_some() {
                    let mut check = initial.check();
                    check.digest = if settings.playback {
                        crate::bridge::initial_hash(&json!(initial), initial.enemy_ids)
                    } else {
                        checksum(&(digest, cards, self.score, initial.enemy_ids))
                    };
                    Driver::Connected(Connected::start(wire, check)?)
                } else {
                    Driver::Live(Box::new(Pair::start(
                        wire,
                        seat,
                        digest,
                        script,
                        delay as u8,
                    )?))
                }
            } else if reference {
                Driver::Reference
            } else {
                Driver::Local(Box::new(Match::new(BASE_RTT_MS, script)?))
            };
            self.network = Some(Session {
                driver,
                delay,
                verified: 0,
                start: now,
                draws,
                poll: current.clone(),
                native_frame: now.frame,
                ticks: 0,
                began: capture_start,
                last: capture_start,
                worlds: world::Confirmations::default(),
            });
        }
        let session = self.network.as_mut().ok_or("no network lab")?;
        // Boss cut-ins can hold the native round clock across device
        // polls. Record every update without modifying the game's clock.
        let frame = session.start.frame + session.ticks as u32;
        let recording = settings.records_duel();
        if present.update != frame {
            return Err("lost logical update");
        }
        if session.native_frame == now.frame && session.ticks > 0 {
            session.poll = session.poll.device_only();
        }
        if session.poll != current && !recording {
            for side in 0..2 {
                let diff = session.poll.current[side]
                    .words()
                    .iter()
                    .zip(current.current[side].words())
                    .enumerate()
                    .filter_map(|(i, (a, b))| (a != b).then_some((i * 4, a, b)))
                    .collect::<Vec<_>>();
                report(json!({"event":"poll_mismatch","frame":frame,"side":side,"diff":diff}));
            }
        }
        if session.start.address != now.address
            || PENDING.with_borrow(Option::is_some)
            || (session.poll != current
                && (!recording
                    || now.inputs != session.poll.current.each_ref().map(InputBlock::buttons)))
        {
            return Err("network input clocks or live handoff diverged");
        }
        // Include normal gameplay, display and frame pacing between
        // consecutive entries. The last interval ends at network_complete.
        let interval_us = capture_start.duration_since(session.last).as_micros() as u64;
        // The first poll follows loading or another round, not a measured update.
        let previous_forward_us = crate::native::PREVIOUS_FORWARD_US
            .take()
            .filter(|_| session.ticks != 0);
        session.last = capture_start;
        if settings.bridge.is_some() && script.ticks() != TEST_TICKS && session.ticks >= ROUND_LIMIT
        {
            return Err("round watchdog expired without a confirmed result");
        }
        if session.ticks >= applied_limit + TAIL {
            let mut tail = Vec::new();
            let (stats, final_counts, matched) = match &mut session.driver {
                Driver::Local(pair) => (pair.stats(), None, 0),
                Driver::Live(pair) => {
                    session.worlds.collect(
                        &self.history,
                        base,
                        session.start.frame,
                        pair.confirmed(),
                        &mut tail,
                    )?;
                    let counts = pair.finish(tail.first().map(checksum)).inspect_err(|_| {
                        report(json!({"event":"paired_mismatch","after":pair.matched,"frame":now.frame}));
                    })?;
                    (pair.stats(), Some(counts), pair.matched)
                }
                Driver::Connected(link) => {
                    session.worlds.collect(
                        &self.history,
                        base,
                        session.start.frame,
                        link.confirmed.min(session.ticks),
                        &mut tail,
                    )?;
                    link.hashes.extend(tail.iter().map(world::World::check));
                    let n = link.end(None)?;
                    if n < limit + session.delay || n > session.worlds.through {
                        return Err("incomplete trial");
                    }
                    (Stats::default(), Some([n, n]), n)
                }
                Driver::Reference => (Stats::default(), None, 0),
            };
            let verified = final_counts.map_or(session.verified, |counts| counts[0].min(counts[1]));
            if recording {
                session
                    .worlds
                    .record(present, base, frame, verified, &mut tail)?;
            } else if reference {
                session.worlds.collect(
                    &self.history,
                    base,
                    session.start.frame,
                    verified,
                    &mut tail,
                )?;
            }
            if verified < limit + session.delay
                || session.worlds.through < verified
                || now.inputs != [0; 2]
            {
                return Err("network tail did not confirm");
            }
            report(
                json!({"event":"network_complete","frame":frame,"native_frame":now.frame,"inputs":now.inputs,
                "verified":verified,"final_counts":final_counts,"worlds":tail,"states":session.worlds.through,"stats":stats,"matched":matched,"ticks":session.ticks,
                "draws":draws.wrapping_sub(session.draws),"interval_us":interval_us,"elapsed_us":capture_start.duration_since(session.began).as_micros() as u64}),
            );
            #[cfg(feature = "trial-replay")]
            profile::finish();
            end(Ok(()));
        }
        // End a human trace after recording the final life loss, before
        // TH19 tears down the round. Keep it as a replayable input prefix.
        if recording {
            let combat = Combat::read(present, base)?;
            if (0..2).any(|side| combat.lives[side] == 0 && combat.state[side] == 2) {
                report(
                    json!({"event":"recording_knockout","frame":frame,"native_frame":now.frame,"ticks":session.ticks,"world":world::World::read(present,base)?}),
                );
                end(Ok(()));
            }
        }
        // Sample exactly once per live dispatch. Rewinds consume GGRS's
        // corrected history and never poll the device or rerun a bot.
        let submitted = if settings.playback {
            Some(0)
        } else if let Some(tape) = archived {
            Some(
                tape.get(session.ticks + session.delay)
                    .map_or(0, |pair| u32::from(pair[seat])),
            )
        } else if let Script::Live(limit) = script {
            Some(if session.ticks >= limit {
                0
            } else if settings.human && (settings.bridge.is_some() || seat == 0) {
                HUMAN_INPUT.get()
            } else {
                // In the local set test one side deliberately leaves itself
                // exposed. Alternate sides to exercise a deciding round.
                if settings.bridge.is_some()
                    && limit == ROUND_LIMIT
                    && seat == usize::from(self.score.round() % 2)
                {
                    0
                } else {
                    bots::local_input(present, base, session.ticks, seat)?
                }
            })
        } else {
            None
        };
        let plan = match &mut session.driver {
            Driver::Local(pair) => pair.advance(seat)?,
            Driver::Live(pair) => pair.advance(submitted)?,
            Driver::Connected(link) => {
                #[cfg(feature = "trial-replay")]
                let _bridge = profile::time(Part::Bridge);
                link.advance(
                    submitted.ok_or("missing local input")?,
                    session.delay,
                    seat,
                    settings.playback,
                )?
            }
            Driver::Reference
                if matches!(script, Script::Duel(_)) && crate::netlab::TAPE.get().is_none() =>
            {
                let next = match session.ticks.checked_sub(session.delay) {
                    Some(t) if t < script.ticks() => {
                        let mut words = bots::input(present, base, t)?;
                        if settings.human {
                            words[0] = match P1_RECORDING.get() {
                                Some(buttons) => u32::from(buttons.get(t).copied().unwrap_or(0)),
                                None => HUMAN_INPUT.get(),
                            };
                        }
                        words
                    }
                    _ => [0; 2],
                };
                crate::netlab::reference_plan(session.ticks, next)
            }
            Driver::Reference => crate::netlab::on_time(session.ticks, session.delay, script),
        };
        session.verified = plan.confirmed[0].min(plan.confirmed[1]);
        if plan.frame != session.ticks {
            return Err("wrong network tick");
        }
        session.ticks += 1;
        let depth = plan.redo.len();
        let mut worlds = Vec::new();
        let confirmed = plan.confirmed[seat].min(plan.frame);
        if depth > 0 {
            if depth > MAX_REWIND || depth >= self.history.frames.len() {
                return Err("network rewind exceeds retained checkpoints");
            }
            let prefix = plan.frame.checked_sub(depth).ok_or("negative rollback")?;
            if prefix > confirmed {
                return Err("attempt to drop unconfirmed history");
            }
            session.worlds.collect(
                &self.history,
                base,
                session.start.frame,
                prefix,
                &mut worlds,
            )?;
            // Discard only the confirmed prefix preceding this correction.
            // GGRS never asks for a previously confirmed input again.
            while self.history.frames.len() > depth + 1 {
                pages::discard(self.history.frames.pop_front().unwrap());
                self.births.pop_front();
            }
        }
        // Exercise retirement and adoption without changing GGRS confirmation
        // or attributing a synthetic correction to either network peer.
        let (words, repeat, passes) = (plan.redo.as_slice(), audit, usize::from(depth > 0));
        #[cfg(feature = "trial-replay")]
        let rewinds =
            if archived.is_some() && self.score.round() == 1 && crate::native::tracing_damage() {
                damage_rewinds(plan.frame)?
            } else {
                0
            };
        #[cfg(feature = "trial-replay")]
        let synthetic;
        #[cfg(feature = "trial-replay")]
        let (words, repeat, passes) = if rewinds > 0 {
            let retained = self.history.frames.len().saturating_sub(1);
            if depth != 0 || !(1..=MAX_REWIND).contains(&retained) {
                return Err("damage probe needs retained history without network correction");
            }
            if rewinds == 1 && retained != MAX_REWIND {
                return Err("damage rewind needs a full window without network correction");
            }
            synthetic = self
                .history
                .frames
                .iter()
                .skip(1)
                .map(|s| s.round.inputs)
                .collect::<Vec<_>>();
            (synthetic.as_slice(), true, rewinds)
        } else {
            (words, repeat, passes)
        };
        // Adopt the first correction before reconstructing its rejected slots.
        // Each pass runs the normal preflight and independent byte audit.
        for _pass in 0..passes {
            #[cfg(feature = "trial-replay")]
            let _correction = profile::time(Part::Correction);
            #[cfg(feature = "trial-replay")]
            if rewinds > 0 {
                let event = if rewinds == 1 {
                    "damage_rewind"
                } else {
                    "damage_birth_rewind"
                };
                report(json!({"event":event,"index":plan.frame,"frame":frame,
                    "native_frame":now.frame,"from":self.history.checkpoint(words.len())?.frame(),
                    "depth":words.len(),"pass":_pass+1}));
            }
            let mut live = registry.lock().map_err(|_| "registry unavailable")?;
            let expired = retire::collect(&mut live, Some(&self.history.frames))?;
            self.generation = live.sequence();
            // SAFETY: Only unlinked, destroyed objects outside the suffix.
            unsafe { crate::native::release_retired(expired) };
            let first = self.history.checkpoint(words.len())?;
            let mut poll = capture(first, base, first.round, self.tasks[1].owner)
                .and_then(|s| s.poll())
                .ok_or("missing network checkpoint inputs")?;
            let mut previous_frame = first.frame();
            for (prior, words) in self.history.frames.iter().skip(1).zip(words) {
                if prior.round.inputs[seat] != words[seat] {
                    return Err("correction changed local input");
                }
                if prior.frame() == previous_frame {
                    poll.advance_device(prior.round.inputs);
                } else {
                    poll.advance(prior.round.inputs);
                }
                previous_frame = prior.frame();
                if capture(prior, base, prior.round, self.tasks[1].owner)
                    .and_then(|s| s.poll())
                    .as_ref()
                    != Some(&poll)
                {
                    return Err("network prediction input preflight failed");
                }
            }
            let present = self.history.frames.back().ok_or("missing prediction")?;
            if !verify_pages(
                memory,
                present,
                None,
                &mut self.history.scratch,
                PoolCheck::Preflight(&live, self.tasks[0].owner),
            ) {
                return Err("network prediction changed before rewind");
            }
            retire::start(&self.history.frames, &live)?;
            drop(live);
            self.deliver(
                memory,
                base,
                registry,
                capture_start,
                late::Inputs::Link {
                    words,
                    audit: repeat,
                },
            )?;
        }
        let state = self.history.checkpoint(0)?;
        let prior = capture(state, base, state.round, self.tasks[1].owner)
            .and_then(|s| s.poll())
            .ok_or("missing adopted input state")?;
        let session = self.network.as_mut().ok_or("lost local session")?;
        if recording {
            session
                .worlds
                .record(state, base, frame, confirmed, &mut worlds)?;
        } else {
            session.worlds.collect(
                &self.history,
                base,
                session.start.frame,
                confirmed,
                &mut worlds,
            )?;
        }
        if let Driver::Live(pair) = &mut session.driver
            && let Err(reason) = pair.compare(&plan, worlds.iter().map(checksum))
        {
            report(
                json!({"event":"paired_mismatch","after":pair.matched,"through":session.verified,"frame":now.frame}),
            );
            return Err(reason);
        }
        if let Driver::Connected(link) = &mut session.driver {
            crate::native::hud::advance(depth, plan.next);
            for w in &worlds {
                let mut check = w.check();
                if settings.playback {
                    check.digest = crate::bridge::world_hash(&json!(w))?;
                }
                link.hashes.push(check);
                if let Some(winner) = w.winner(self.score)? {
                    let matched = link.end(Some(winner))?;
                    if matched != w.index_from(session.start.frame) {
                        return Err("unverified round result");
                    }
                    let number = self.score.round();
                    self.score.award(winner)?;
                    // The verifier expects victory inputs immediately after the result.
                    #[cfg(feature = "trial-replay")]
                    profile::finish();
                    let event = if w.timeout.is_some() {
                        "confirmed_timeout"
                    } else {
                        "confirmed_knockout"
                    };
                    report(json!({"event":event,"frame":frame,"round":number,
                        "winner":winner,"score":self.score,"matched":matched,"victory_ticks":crate::bridge::VICTORY_TICKS,
                        "worlds":worlds.iter().take_while(|x| x.index_from(session.start.frame) <= matched).collect::<Vec<_>>()}));
                    VICTORY.set(Some((winner as usize, 0, self.score)));
                    let Driver::Connected(link) =
                        self.network.take().ok_or("missing session")?.driver
                    else {
                        return Err("lost match connection");
                    };
                    *WIRE.lock().map_err(|_| "lost launcher socket")? = Some(link.wire);
                    // No checkpoint, poll, task owner or speculative input
                    // may outlive its native round. Keep the room and score.
                    *self = Self {
                        score: self.score,
                        knockout_ids: Some(w.enemy_ids),
                        ..Self::default()
                    };
                    #[cfg(feature = "trial-replay")]
                    crate::native::damage_boundary("before_collect", number);
                    crate::native::discard_retired(registry);
                    #[cfg(feature = "trial-replay")]
                    crate::native::damage_boundary("after_collect", number);
                    PENDING.set(None);
                    HUMAN_INPUT.set(0);
                    #[cfg(feature = "trial-replay")]
                    UNCAPPED.set(None);
                    BETWEEN.set(true);
                    return Ok(());
                }
            }
            if link.wait_us >= 1000 || session.ticks.is_multiple_of(60) {
                report(
                    json!({"event":"bridge_progress","matched":link.matched,"wait_us":link.wait_us,"frame":frame}),
                );
            }
        }
        session.native_frame = state.frame();
        session.poll = prior.clone();
        session.poll.advance(plan.next);
        PENDING.set(Some(Pending {
            human: settings.human,
            prior,
            words: plan.next,
        }));
        if settings.playback {
            // Rewatching a recording should not create a second full match log.
            return Ok(());
        }
        report(
            json!({"event":"network_tick","frame":frame,"native_frame":now.frame,"index":plan.frame,"confirmed":plan.confirmed,
            "depths":plan.depths,"submitted":submitted,"next":plan.next,"live":now.inputs,"draws":draws.wrapping_sub(session.draws),
            "worlds":worlds,"interval_us":interval_us,"previous_forward_us":previous_forward_us,
            "checkpoint_us":checkpoint_us,"total_us":capture_start.elapsed().as_micros() as u64}),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rematch_waits_for_old_stage_tasks_even_with_a_menu() {
        let base = 0x400000;
        let menu = (11, base + 1, 2);
        let persistent = (26, base + 0xdd6b0, 3);
        remember_menu(base, Some(vec![menu, persistent]));
        assert!(!stage_tasks_gone(base, vec![]));
        assert!(menu_signature(base, vec![menu; crate::observe::UPDATE_TASK_LIMIT]).is_none());
        for (slot, priority, callback, _, _) in MANAGERS {
            assert!(!stage_tasks_gone(
                base,
                vec![menu, persistent, (priority, base + callback, slot)]
            ));
        }
        assert!(!stage_tasks_gone(base, vec![menu, (26, base + 0xdd6b0, 4)]));
        assert!(stage_tasks_gone(base, vec![(11, base + 1, 5), persistent]));
        remember_menu(base, None);
        assert!(!stage_tasks_gone(base, vec![menu, persistent]));
    }

    #[test]
    fn rematch_requires_teardown_and_clears_match_local_state() {
        let mut run = Run {
            score: crate::bridge::Score([2, 1]),
            knockout_ids: Some([9, 7]),
            ..Run::default()
        };
        START.set(Some([1, 2, 3, 4]));
        SELECTED.set(Some(Pick::DEFAULTS));
        BETWEEN.set(true);
        HUMAN_INPUT.set(255);
        assert!(run.completed_match().is_err());
        RETURNING.set(Some((500, 0)));
        run.births.push_back(vec![3]);
        assert!(run.completed_match().is_err());
        run.births.clear();
        DESYNC.set(true);
        assert!(run.completed_match().is_err());
        DESYNC.set(false);
        assert_eq!(run.completed_match(), Ok([9, 7]));
        RUN.set(run);
        begin_match(2);
        RUN.with_borrow(|r| {
            assert_eq!(r.score, crate::bridge::Score::default());
            assert_eq!(r.knockout_ids, None);
            assert!(r.completed_match().is_err());
        });
        assert_eq!(MATCH_NUMBER.get(), Some(2));
        assert_eq!(START.get(), None);
        assert_eq!(SELECTED.get(), None);
        assert_eq!(HUMAN_INPUT.get(), 0);
        assert!(!between_rounds() && !returning());
    }

    #[test]
    fn reused_checksum_buffer_preserves_wire_digests() {
        for size in [512, 0, 4, 2048, 1] {
            let fields = (42u32, vec![17u8; size], [123u32, 456]);
            let encoded = bincode::serialize(&fields).unwrap();
            let expected: [u8; 32] = Sha256::digest(encoded).into();
            assert_eq!(checksum(&fields), expected);
        }
    }

    #[test]
    fn chained_holds_keep_every_poll_and_reject_skipped_ticks() {
        let mut native = 420;
        let mut logical = 420;
        // No intervening charge releases required. Adjacent cut-ins
        // without an advancing frame are one continuous clock hold.
        for duration in [1, 12, 39, 39, 2] {
            for _ in 0..duration {
                logical += 1;
                check_clock(native, native, logical, true).unwrap();
                check_clock(native, native, logical, false).unwrap();
            }
            logical += 1;
            check_clock(native, native + 1, logical, true).unwrap();
            native += 1;
        }
        assert_eq!(logical - native, 93);
        for invalid in [native - 1, native + 2] {
            assert!(check_clock(native, invalid, logical + 1, true).is_err());
            assert!(check_clock(native, invalid, logical + 1, false).is_err());
        }
    }

    #[test]
    fn duel_recordings_require_bounded_input_pairs_and_a_seed() {
        let reference = "offline-reference-auto\nduel=300\nseed=[1,0,42,0]";
        assert_eq!(parse_marker(reference).unwrap().script, Script::Duel(300));
        assert!(parse_marker(&format!("{reference}\nhuman")).unwrap().human);
        assert!(parse_marker("offline-reference-auto\nhuman\nseed=[1,0,42,0]").is_none());
        assert!(parse_marker("offline-host-auto\nhuman").is_none());
        let recording = format!("{reference}\nhuman\np1=[1,255]");
        assert_eq!(parse_marker(&recording).unwrap().p1.unwrap(), vec![1, 255]);
        assert!(parse_marker(&recording.replace("255", "256")).is_none());
        assert!(parse_marker(&recording.replace("human\n", "")).is_none());
        let host = reference.replace("reference", "host");
        assert!(parse_marker(&host).is_none());
        let tape = serde_json::to_string(&vec![[1, 255]; 300]).unwrap();
        let marker = format!("{host}\ntape={tape}");
        assert_eq!(parse_marker(&marker).unwrap().tape.unwrap().len(), 300);
        assert!(parse_marker(&marker.replace("255", "256")).is_none());
        assert!(parse_marker(&marker.replace("300", "301")).is_none());
        assert!(parse_marker(&marker.replace("host", "reference")).is_some());
        for ticks in [0, 299, 18001] {
            assert!(parse_marker(&reference.replace("300", &ticks.to_string())).is_none());
        }
    }

    #[test]
    fn bridge_is_exclusive_and_needs_an_agreed_delay() {
        let marker = "offline-guest-single-auto\nlive=300\nhuman\ndelay=2\nbridge=9123,0123456789abcdef0123456789abcdef";
        assert!(parse_marker(marker).unwrap().bridge.is_some());
        let picks = [
            Pick {
                character: 1,
                card: 2,
            },
            Pick {
                character: 0,
                card: 1,
            },
        ];
        let encoded = serde_json::to_string(&picks).unwrap();
        let good = format!("{marker}\npicks={encoded}");
        assert_eq!(parse_marker(&good).unwrap().picks, Some(picks));
        assert!(parse_marker(&format!("{good}\npicks={encoded}")).is_none());
        assert!(parse_marker(&good.replace("\"character\":1", "\"character\":18")).is_some());
        assert!(parse_marker(&good.replace("\"character\":1", "\"character\":19")).is_none());
        assert!(parse_marker(&good.replace("\"card\":2", "\"card\":38")).is_some());
        assert!(parse_marker(&good.replace("\"card\":2", "\"card\":39")).is_none());
        for bad in [
            marker.replace("9123,", "0,"),
            marker.replace("delay=2\n", ""),
            marker.replace("single-auto", "auto"),
            format!("{marker}\npair=1234,0123456789abcdef0123456789abcdef"),
        ] {
            assert!(parse_marker(&bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn live_seats_require_a_pair_and_no_input_tape() {
        let host = "offline-host-single-auto\nlive=300\npair=0,12345678123456781234567812345678";
        let guest = host.replace("host", "guest").replace("pair=0,", "pair=42,");
        for marker in [host, guest.as_str()] {
            for delay in 0..=9 {
                let text = format!("{marker}\nhuman\ndelay={delay}");
                let config = parse_marker(&text).unwrap();
                assert!(config.human);
                assert_eq!(config.delay, Some(delay));
                assert_eq!(config.script, Script::Live(300));
            }
            for suffix in [
                "delay=10",
                "delay=0\ndelay=2",
                "tape=[]",
                "duel=600",
                "long",
                "human\np1=[1]",
            ] {
                assert!(parse_marker(&format!("{marker}\n{suffix}")).is_none());
            }
        }
        assert!(parse_marker("offline-host-auto\nlive=300").is_none());
    }

    #[test]
    fn only_auto_menu_hosts_can_override_a_paired_seed() {
        let token = "12345678123456781234567812345678";
        let marker = format!("offline-host-single-auto\nlong\npair=0,{token}\nseed=[1,0,42,0]");
        let host = parse_marker(&marker).unwrap();
        assert_eq!(host.seed, Some([1, 0, 42, 0]));
        assert_eq!(host.script, Script::Long);
        let marker = format!("offline-guest-auto\npair=1234,{token}");
        let guest = parse_marker(&marker).unwrap();
        assert_eq!(guest.pair.unwrap().0, 1234);
        assert_eq!(host.pair.unwrap().1, guest.pair.unwrap().1);
        assert!(parse_marker(&format!("{marker}\nseed=[1,0,1,0]")).is_none());
        for invalid in [
            "offline-guest\nseed=[1,0,2,0]",
            "offline-host-auto\nseed=[0,0,1,0]",
            "offline-reference-auto\nseed=[1,0,2147483647,0]",
            "offline-guest-auto\nseed=[1,0,1]",
            "offline-host-auto\nseed=[1,0,1,0]\nseed=[1,0,1,0]",
            "offline-host-auto\nlong\nlong",
            "offline-host-auto\npair=0,abc",
            "offline-guest-auto\npair=0,12345678123456781234567812345678",
            "offline-reference-auto\npair=10,12345678123456781234567812345678",
        ] {
            assert!(parse_marker(invalid).is_none(), "{invalid}");
        }
    }
}
