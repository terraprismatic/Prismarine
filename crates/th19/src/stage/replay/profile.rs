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
        json!({"event":"replay_profile", "round":round, "polls":self.capture.calls,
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
                "resim_queries":r.queries, "resim_cached":r.cached}})
    }
}

thread_local! {
    static ROUND: Cell<u8> = const { Cell::new(0) };
    static DISPATCH: Cell<Option<Part>> = const { Cell::new(None) };
    static WINDOW: RefCell<Window> = RefCell::default();
}

pub(super) fn begin(round: u8) {
    WINDOW.with_borrow_mut(|w| w.tasks.resize(ORDER.len(), Stat::default()));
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
