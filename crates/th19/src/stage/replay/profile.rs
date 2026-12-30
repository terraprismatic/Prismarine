//! Paced archive replays only. Keep fixed counters on the dispatch thread:
//! callbacks can re-enter allocation hooks, so never hold a borrow across one.
use super::{ORDER, json, report};
use std::cell::{Cell, RefCell};
use std::time::Instant;

const POLLS: u32 = 120;

#[derive(Clone, Copy)]
pub(crate) enum Part {
    Forward,
    Capture,
    Bridge,
    World,
    Correction,
    Restore,
    Verify,
    Resim,
    Recapture,
    Task(usize),
    Alloc,
    Free,
}
use Part::*;

#[derive(Clone, Copy)]
pub(super) enum Component {
    Core,
    Ecl,
    Other,
    // Keep animation phases contiguous for the legacy aggregate.
    AnimationSetup,
    Query,
    Blocks,
    Walk,
    Effects,
    Background,
    Meshes,
}

const COMPONENTS: usize = Component::Meshes as usize + 1;

#[derive(Default, serde::Serialize)]
struct SpriteSampleBytes {
    total: u64,
    changed_512: u64,
    changed_1024: u64,
    changed_2048: u64,
}

impl SpriteSampleBytes {
    fn record(&mut self, old: &[u8], new: &[u8]) {
        debug_assert_eq!(old.len(), new.len());
        self.total += new.len() as u64;
        // Count a larger chunk once even when several of its children differ.
        let mut last_kib = None;
        let mut last_pair = None;
        for (i, (a, b)) in old.chunks(512).zip(new.chunks(512)).enumerate() {
            if a == b {
                continue;
            }
            self.changed_512 += b.len() as u64;
            if last_kib != Some(i / 2) {
                last_kib = Some(i / 2);
                self.changed_1024 += (new.len() - i / 2 * 1024).min(1024) as u64;
            }
            if last_pair != Some(i / 4) {
                last_pair = Some(i / 4);
                self.changed_2048 += (new.len() - i / 4 * 2048).min(2048) as u64;
            }
        }
    }
}

#[derive(Default, serde::Serialize)]
pub(super) struct SpritePages {
    #[serde(skip)]
    sample_bytes: SpriteSampleBytes,
    pub(super) dirty: u64,
    candidates: u64,
    unchanged: u64,
    copied: u64,
    bytes: u64,
    detached: u64,
    recycled: u64,
    sampled: u64,
    first_chunk_sum: u64,
}

impl SpritePages {
    pub(super) fn unchanged(&mut self) {
        self.candidates += 1;
        self.unchanged += 1;
    }

    pub(super) fn copied(&mut self, old: &[u8], new: &[u8], recycled: bool, first: bool) {
        self.candidates += 1;
        self.copied += 1;
        self.bytes += new.len() as u64;
        self.recycled += u64::from(recycled);
        self.detached += u64::from(first);
        // Sample saved bytes only; never reread the game for diagnostics.
        if self.copied % 31 == 1 {
            self.sample_bytes.record(old, new);
            if let Some(i) = old.chunks(64).zip(new.chunks(64)).position(|(a, b)| a != b) {
                self.sampled += 1;
                self.first_chunk_sum += i as u64;
            }
        }
    }
}

#[derive(Default)]
struct CheckpointStats {
    sprite_pages: SpritePages,
    calls: u32,
    ns: [u64; COMPONENTS],
}

impl CheckpointStats {
    fn event(&self) -> serde_json::Value {
        use Component::*;
        let animations: u64 = self.ns[AnimationSetup as usize..].iter().sum();
        json!({"calls":self.calls, "sprite_pages":self.sprite_pages,
                    "sprite_sample_bytes":self.sprite_pages.sample_bytes, "times_ns":{
            "core":self.ns[Core as usize], "ecl":self.ns[Ecl as usize],
            "animations":animations, "other":self.ns[Other as usize]},
            "animation_ns":{
                "setup":self.ns[AnimationSetup as usize], "query":self.ns[Query as usize],
                "blocks":self.ns[Blocks as usize], "walk":self.ns[Walk as usize],
                "effects":self.ns[Effects as usize], "background":self.ns[Background as usize],
                "meshes":self.ns[Meshes as usize]}})
    }
}

pub(super) struct Checkpoint {
    pub(super) sprite_pages: SpritePages,
    lane: usize,
    part: Component,
    start: Instant,
    ns: [u64; COMPONENTS],
}

pub(super) fn checkpoint() -> Option<Checkpoint> {
    CHECKPOINT_LANE.get().map(|lane| Checkpoint {
        sprite_pages: WINDOW
            .with_borrow_mut(|w| std::mem::take(&mut w.checkpoints[lane].sprite_pages)),
        lane,
        part: Component::Core,
        start: Instant::now(),
        ns: [0; COMPONENTS],
    })
}

impl Checkpoint {
    pub(super) fn switch(&mut self, part: Component) {
        let now = Instant::now();
        self.ns[self.part as usize] += (now - self.start).as_nanos() as u64;
        self.part = part;
        self.start = now;
    }
}

impl Drop for Checkpoint {
    fn drop(&mut self) {
        self.switch(self.part);
        WINDOW.with_borrow_mut(|w| {
            let stats = &mut w.checkpoints[self.lane];
            stats.sprite_pages = std::mem::take(&mut self.sprite_pages);
            stats.calls += 1;
            for (total, ns) in stats.ns.iter_mut().zip(self.ns) {
                *total += ns;
            }
        });
    }
}

#[derive(Clone, Copy, Default)]
struct Stat {
    calls: u32,
    ns: u64,
    max: u64,
}

impl Stat {
    fn add(&mut self, ns: u64) {
        self.calls += 1;
        self.ns += ns;
        self.max = self.max.max(ns);
    }
}

#[derive(Default)]
struct Dispatch {
    ticks: Stat,
    alloc: Stat,
    free: Stat,
    queries: u64,
    cached: u64,
}

#[derive(Default)]
struct Window {
    forward: Dispatch,
    resim: Dispatch,
    capture: Stat,
    bridge: Stat,
    world: Stat,
    correction: Stat,
    restore: Stat,
    verify: Stat,
    recapture: Stat,
    tasks: Vec<Stat>,
    checkpoints: [CheckpointStats; 2],
}

impl Window {
    fn event(&self, round: u8) -> serde_json::Value {
        let tasks: Vec<_> = self
            .tasks
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let occurrence = usize::from(i > 0 && ORDER[i] == ORDER[i - 1]);
                (s.calls != 0).then_some((ORDER[i], occurrence, s.calls, s.ns, s.max))
            })
            .collect();
        let (f, r) = (&self.forward, &self.resim);
        let mut event = json!({"event":"replay_profile", "round":round, "polls":self.capture.calls,
            "forward_ticks":f.ticks.calls, "corrected_ticks":r.ticks.calls,
            "corrections":self.correction.calls, "tasks":tasks,
            "times_ns":{"forward":f.ticks.ns, "resim":r.ticks.ns,
                "capture":self.capture.ns, "bridge":self.bridge.ns, "world":self.world.ns,
                "correction":self.correction.ns, "restore":self.restore.ns,
                "verify":self.verify.ns, "recapture":self.recapture.ns,
                "forward_alloc":f.alloc.ns, "forward_free":f.free.ns,
                "resim_alloc":r.alloc.ns, "resim_free":r.free.ns},
            "counts":{"forward_alloc":f.alloc.calls, "forward_free":f.free.calls,
                "resim_alloc":r.alloc.calls, "resim_free":r.free.calls,
                "forward_queries":f.queries, "forward_cached":f.cached,
                "resim_queries":r.queries, "resim_cached":r.cached}});
        if self.checkpoints.iter().any(|s| s.calls != 0) {
            event["checkpoint_components"] = json!({"capture":self.checkpoints[0].event(),
                "recapture":self.checkpoints[1].event()});
        }
        event
    }
}

thread_local! {
    static ROUND: Cell<u8> = const { Cell::new(0) };
    static DISPATCH: Cell<Option<Part>> = const { Cell::new(None) };
    static WINDOW: RefCell<Window> = RefCell::default();
    static CHECKPOINT_ENABLED: Cell<bool> = const { Cell::new(false) };
    static CHECKPOINT_LANE: Cell<Option<usize>> = const { Cell::new(None) };
}

pub(super) fn begin(round: u8) {
    WINDOW.with_borrow_mut(|w| w.tasks.resize(ORDER.len(), Stat::default()));
    CHECKPOINT_ENABLED
        .set(std::env::var("PRISMARINE_REPLAY_PROFILE_CHECKPOINTS").as_deref() == Ok("1"));
    ROUND.set(round);
}

fn flush(last: bool) {
    let event = WINDOW.with_borrow_mut(|w| {
        if w.capture.calls == 0 || (!last && w.capture.calls < POLLS) {
            return None;
        }
        let event = w.event(ROUND.get());
        w.tasks.fill(Stat::default());
        *w = Window {
            tasks: std::mem::take(&mut w.tasks),
            ..Window::default()
        };
        Some(event)
    });
    if let Some(event) = event {
        report(event);
    }
}

pub(super) fn finish() {
    if ROUND.get() != 0 {
        flush(true);
        ROUND.set(0);
    }
}

pub(crate) struct Timer(Part, Instant);

pub(crate) fn time(part: Part) -> Option<Timer> {
    if ROUND.get() == 0 {
        return None;
    }
    match part {
        Forward | Resim => DISPATCH.set(Some(part)),
        Alloc | Free if DISPATCH.get().is_none() => return None,
        Capture | Recapture if CHECKPOINT_ENABLED.get() => {
            CHECKPOINT_LANE.set(Some(usize::from(matches!(part, Recapture))));
        }
        _ => {}
    }
    Some(Timer(part, Instant::now()))
}

fn dispatch(w: &mut Window) -> &mut Dispatch {
    match DISPATCH.get() {
        Some(Forward) => &mut w.forward,
        Some(Resim) => &mut w.resim,
        _ => unreachable!(),
    }
}

// Do not sample the clock for each segment of a dense laser.
pub(crate) fn scope_query(cached: bool) {
    if DISPATCH.get().is_some() {
        WINDOW.with_borrow_mut(|w| {
            let d = dispatch(w);
            d.queries += 1;
            d.cached += u64::from(cached);
        });
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let ns = self.1.elapsed().as_nanos() as u64;
        WINDOW.with_borrow_mut(|w| {
            let stat = match self.0 {
                Forward => &mut w.forward.ticks,
                Resim => &mut w.resim.ticks,
                Capture => &mut w.capture,
                Bridge => &mut w.bridge,
                World => &mut w.world,
                Correction => &mut w.correction,
                Restore => &mut w.restore,
                Verify => &mut w.verify,
                Recapture => &mut w.recapture,
                Task(i) => &mut w.tasks[i],
                Alloc => &mut dispatch(w).alloc,
                Free => &mut dispatch(w).free,
            };
            stat.add(ns);
        });
        if matches!(self.0, Capture | Recapture) && CHECKPOINT_ENABLED.get() {
            CHECKPOINT_LANE.set(None);
        }
        if matches!(self.0, Forward | Resim) {
            DISPATCH.set(None);
        }
        if matches!(self.0, Forward) {
            flush(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subpage_estimates_count_shared_parents_and_short_tails_once() {
        let mut stats = SpriteSampleBytes::default();
        let mut bytes = [0; 3071];
        for i in [0, 511, 512, 3070] {
            bytes[i] = 1;
        }
        stats.record(&[0; 3071], &bytes);
        assert_eq!(stats.total, 3071);
        assert_eq!(stats.changed_512, 1535);
        assert_eq!(stats.changed_1024, 2047);
        assert_eq!(stats.changed_2048, 3071);
    }

    #[test]
    fn equal_copies_count_bytes_but_have_no_first_difference() {
        let mut pages = SpritePages::default();
        pages.copied(&[0; 4096], &[0; 4096], true, true);
        assert_eq!(pages.sample_bytes.total, 4096);
        assert_eq!(pages.sample_bytes.changed_512, 0);
        assert_eq!(pages.sampled, 0);
        assert_eq!(pages.unchanged, 0);
    }

    #[test]
    fn checkpoint_samples_follow_the_outer_timer_lane() {
        begin(1);
        CHECKPOINT_ENABLED.set(false);
        {
            let _capture = time(Capture);
            assert!(checkpoint().is_none());
        }
        assert!(WINDOW.with_borrow(|w| w.event(1).get("checkpoint_components").is_none()));
        CHECKPOINT_ENABLED.set(true);
        for part in [Capture, Recapture, Recapture] {
            let _outer = time(part);
            let mut sample = checkpoint().unwrap();
            sample.sprite_pages.unchanged();
            sample
                .sprite_pages
                .copied(&[0; 65], &[&[0u8; 64][..], &[1]].concat(), true, true);
            sample.switch(Component::Ecl);
            sample.switch(Component::AnimationSetup);
            sample.switch(Component::Walk);
            sample.switch(Component::Other);
        }
        assert!(checkpoint().is_none());
        let event = WINDOW.with_borrow(|w| w.event(1));
        assert_eq!(event["checkpoint_components"]["capture"]["calls"], 1);
        assert_eq!(event["checkpoint_components"]["recapture"]["calls"], 2);
        for lane in ["capture", "recapture"] {
            let stats = &event["checkpoint_components"][lane];
            assert_eq!(stats["sprite_sample_bytes"]["total"], 65);
            let pages = &stats["sprite_pages"];
            assert_eq!(pages["candidates"], stats["calls"].as_u64().unwrap() * 2);
            assert_eq!(pages["recycled"], stats["calls"]);
            assert_eq!(pages["sampled"], 1);
            assert_eq!(pages["first_chunk_sum"], 1);
            let phases = stats["animation_ns"].as_object().unwrap();
            assert_eq!(phases.len(), 7);
            let total: u64 = phases.values().map(|n| n.as_u64().unwrap()).sum();
            assert_eq!(stats["times_ns"]["animations"], total);
        }
        finish();
        assert!(WINDOW.with_borrow(|w| w.event(1).get("checkpoint_components").is_none()));
    }

    #[test]
    fn nested_hooks_stay_with_their_dispatch_and_windows_reset() {
        assert!(time(Forward).is_none());
        begin(1);
        drop(time(Capture));
        assert!(time(Alloc).is_none());
        {
            let _forward = time(Forward);
            drop(time(Free));
            scope_query(false);
        }
        {
            let _correction = time(Correction);
            let _resim = time(Resim);
            let _task = time(Task(6));
            drop(time(Alloc));
            scope_query(true);
        }
        let event = WINDOW.with_borrow(|w| w.event(1));
        assert_eq!(event["polls"], 1);
        assert_eq!(event["forward_ticks"], 1);
        assert_eq!(event["corrected_ticks"], 1);
        assert_eq!(event["counts"]["forward_free"], 1);
        assert_eq!(event["counts"]["forward_alloc"], 0);
        assert_eq!(event["counts"]["resim_alloc"], 1);
        assert_eq!(event["counts"]["resim_cached"], 1);
        assert_eq!(event["tasks"][0][0], 25);
        assert_eq!(event["tasks"][0][1], 1);
        assert_eq!(event["tasks"].as_array().unwrap().len(), 1);
        for _ in 1..POLLS {
            drop(time(Capture));
            drop(time(Forward));
        }
        WINDOW.with_borrow(|w| assert_eq!(w.capture.calls, 0));
        drop(time(Capture));
        finish();
        assert!(time(Forward).is_none());
        WINDOW.with_borrow(|w| assert_eq!(w.capture.calls, 0));
    }
}
