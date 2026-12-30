//! Two real rollback sessions on an in-memory link. Only dispatch costs and
//! delivery times are modeled; this example never starts TH19 or a room.
use ggrs::{Message, NonBlockingSocket};
use prismarine_netplay::link_test::FrameTimer;
use prismarine_rollback::{FPS, MAX_PREDICTION, Rollback, Seat, Tick};
use prismarine_th19::bridge::ROUND_LIMIT;
use prismarine_th19::simulation::{Timeline, from_native};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const FRAME: u64 = 1_000_000_u64.div_ceil(FPS as u64);
const MAX_CATCH_UP: usize = 3;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Scenario {
    Equal,
    SlowHost,
    SlowGuest,
    Burst,
    Asymmetric,
    Reverse,
}

impl Scenario {
    // Microseconds indexed by sender. Hold the round trip at 50 ms.
    fn latency(self) -> [u64; 2] {
        match self {
            Self::Asymmetric => [40_000, 10_000],
            Self::Reverse => [10_000, 40_000],
            _ => [25_000; 2],
        }
    }

    fn work(self, seat: usize, frame: usize, depth: u8, cost: CorrectionCost) -> u64 {
        let normal = match (self, seat) {
            (Self::SlowHost, 0) | (Self::SlowGuest, 1) => 17_500,
            (Self::Burst, 0) if (frame + 1).is_multiple_of(120) => 78_000,
            _ => 8_000,
        };
        normal + cost.micros(depth)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum CorrectionCost {
    #[default]
    Baseline,
    Dense,
}

impl CorrectionCost {
    fn micros(self, depth: u8) -> u64 {
        if depth == 0 {
            return 0;
        }
        // Dense: rounded restore + verify and update + recapture from
        // Mamizou/Zanmu replay 7f51a4e4ad48d194, round 2.
        let (fixed, per_tick) = match self {
            Self::Baseline => (1_000, 2_500),
            Self::Dense => (4_500, 4_100),
        };
        fixed + per_tick * u64::from(depth)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Policy {
    Free,
    Current,
    Budget,
    Trim,
}

#[derive(Deserialize)]
struct Tape {
    round: u8,
    inputs: Vec<[u8; 2]>,
}

#[derive(Deserialize)]
struct Request {
    rounds: Vec<Tape>,
    scenarios: Vec<Scenario>,
    delays: Vec<u8>,
    policies: Vec<Policy>,
    #[serde(default)]
    correction_cost: CorrectionCost,
    #[serde(default)]
    input_queue: usize,
    #[serde(default)]
    confirmed_saving_us: u64,
    #[serde(default)]
    catch_up: usize,
    realtime: bool,
}

#[derive(Default)]
struct Link {
    now: u64,
    latency: [u64; 2],
    inbox: [VecDeque<(u64, Message)>; 2],
}

struct Socket(usize, Rc<RefCell<Link>>);

impl NonBlockingSocket<usize> for Socket {
    fn send_to(&mut self, message: &Message, to: &usize) {
        let mut link = self.1.borrow_mut();
        let due = link.now + link.latency[self.0];
        link.inbox[*to].push_back((due, message.clone()));
    }

    fn receive_all_messages(&mut self) -> Vec<(usize, Message)> {
        let mut link = self.1.borrow_mut();
        let now = link.now;
        let queue = &mut link.inbox[self.0];
        let mut messages = Vec::new();
        while queue.front().is_some_and(|(due, _)| *due <= now) {
            messages.push((1 - self.0, queue.pop_front().unwrap().1));
        }
        messages
    }
}

#[derive(Default, Serialize, Debug, PartialEq)]
struct Metrics {
    verified: usize,
    corrections: usize,
    replayed: usize,
    peak_depth: u8,
    waits: usize,
    wait_ms: f64,
    pace_ms: f64,
    mean_unconfirmed: f64,
    mean_queue_ms: f64,
    peak_queue_ms: f64,
    mean_input_ms: f64,
    peak_input_ms: f64,
    confirmed_dispatches: usize,
    discounted: usize,
    // Wall-clock estimates are meaningless in virtual runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    recommendations: Option<[u64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    catch_up: Option<CatchUpMetrics>,
}

#[derive(Default, Serialize, Debug, PartialEq)]
struct CatchUpMetrics {
    advances: usize,
    peak_streak: usize,
    peak_pending: usize,
    // Recovery here means the temporary queue drained, not that a seat
    // regained its phase relative to the other seat or the start of the round.
    recovered: usize,
    peak_recovery_ms: f64,
    shortened_ms: f64,
}

#[derive(Default)]
struct CatchUp {
    started: u64,
    buffer_until: u64,
    due: u64,
    finished: u64,
    streak: usize,
}

impl CatchUp {
    fn dispatch_at(&self, regular: u64, limit: usize) -> u64 {
        if self.streak < limit {
            // Only compress the cadence for a deadline that has already passed.
            regular.min(self.finished.max(self.due + 1))
        } else {
            regular
        }
    }
}

#[derive(Default)]
struct Peer {
    submitted: Vec<u32>,
    applied: Vec<[u32; 2]>,
    // GGRS can revise a queued pair before the game consumes it. Only
    // revisions to already dispatched inputs incur native replay work.
    dispatched: Vec<[u32; 2]>,
    pending: VecDeque<u64>,
    sampled: Vec<u64>,
    repair_from: Option<usize>,
    previous_known: bool,
    ready: u64,
    confirmed: usize,
    next: u64,
    deadline: u64,
    wait_start: Option<u64>,
    pace_start: Option<u64>,
    depth: u8,
    consecutive: usize,
    window: usize,
    over_budget: bool,
    catch_up: CatchUp,
    metrics: Metrics,
}

impl Peer {
    // At 50 ms RTT, allow two ticks in flight minus input delay. Only the
    // 30-update budget policy adds half a tick of slack to the mean.
    fn sample(&mut self, delay: usize) {
        let outstanding = self.applied.len() - self.confirmed;
        self.metrics.mean_unconfirmed += outstanding as f64;
        let target = 2usize.saturating_sub(delay);
        self.consecutive = if outstanding > target {
            self.consecutive + 1
        } else {
            0
        };
        self.window += outstanding;
        if self.applied.len().is_multiple_of(30) {
            self.over_budget = self.window > 30 * target + 15;
            self.window = 0;
        }
    }

    fn event(&self, model: Model) -> (u64, bool) {
        if model.catch_up != 0 {
            // Sample at the normal producer cadence only while the trigger job
            // is still running. Once dispatch resumes, drain without refilling.
            let can_buffer =
                self.next < self.catch_up.buffer_until && self.pending.len() < model.catch_up + 1;
            return if can_buffer {
                (self.next, false)
            } else if self.pending.is_empty() {
                (self.next.max(self.ready), false)
            } else {
                (self.catch_up.dispatch_at(self.ready, model.catch_up), true)
            };
        }
        if !self.pending.is_empty()
            && (self.pending.len() >= model.capacity || self.ready <= self.next)
        {
            (self.ready, true)
        } else {
            (self.next, false)
        }
    }

    fn revise(&mut self, from: usize) {
        if from < self.dispatched.len() {
            self.repair_from = Some(self.repair_from.map_or(from, |old| old.min(from)));
        }
    }

    fn dispatch(
        &mut self,
        now: u64,
        seat: usize,
        frames: usize,
        pad: usize,
        model: Model,
    ) -> Result<()> {
        let sent = self.pending.pop_front().ok_or("empty input queue")?;
        let n = self.dispatched.len();
        let from = self.repair_from.take().unwrap_or(n);
        if n - from > MAX_PREDICTION {
            return Err("native replay exceeds checkpoint history".into());
        }
        self.dispatched.truncate(from);
        self.dispatched.extend_from_slice(&self.applied[from..=n]);
        let width = n.min(frames + pad).saturating_sub(from.max(pad));
        if width > 0 {
            self.metrics.corrections += 1;
            self.metrics.replayed += width;
            self.metrics.peak_depth = self.metrics.peak_depth.max(width as u8);
        }
        if n < frames {
            let age = (now - sent) as f64 / 1000.;
            self.metrics.mean_queue_ms += age;
            self.metrics.peak_queue_ms = self.metrics.peak_queue_ms.max(age);
            self.metrics.confirmed_dispatches += usize::from(n < self.confirmed);
        }
        if (pad..frames + pad).contains(&n) {
            let age = (now - self.sampled[n - pad]) as f64 / 1000.;
            self.metrics.mean_input_ms += age;
            self.metrics.peak_input_ms = self.metrics.peak_input_ms.max(age);
        }
        let mut work = model.scenario.work(seat, n, (n - from) as u8, model.cost);
        // Sensitivity test only: no discount on the first known step, a
        // repair, or a boundary that may need a full prediction base.
        let known = n < self.confirmed;
        if model.saving_us != 0 && known && self.previous_known && n == from && n < frames {
            work -= model.saving_us;
            self.metrics.discounted += 1;
        }
        self.previous_known = known;
        if let Some(metrics) = &mut self.metrics.catch_up {
            let catch = &mut self.catch_up;
            catch.finished = now + work;
            if sent == now {
                // Work includes the full modeled update and replay costs; no
                // presentation work is skipped or subtracted by catch-up.
                catch.started = now;
                catch.buffer_until = if work > FRAME { catch.finished } else { 0 };
                catch.due = now + FRAME;
                catch.streak = 0;
            } else {
                catch.buffer_until = 0;
                catch.streak = if now < self.ready {
                    catch.streak + 1
                } else {
                    0
                };
                catch.due += FRAME;
                if n < frames {
                    if catch.streak > 0 {
                        metrics.advances += 1;
                        metrics.peak_streak = metrics.peak_streak.max(catch.streak);
                        metrics.shortened_ms += (self.ready - now) as f64 / 1000.;
                    }
                    if self.pending.is_empty() {
                        metrics.recovered += 1;
                        metrics.peak_recovery_ms = metrics
                            .peak_recovery_ms
                            .max((now - catch.started) as f64 / 1000.);
                    }
                }
            }
        }
        self.ready = now + FRAME.max(work);
        Ok(())
    }

    fn check(&mut self, seat: usize, delay: usize, tape: &Tape, confirmed: usize) -> Result<()> {
        for i in self.confirmed..confirmed {
            let expected = if i < delay {
                [0; 2]
            } else {
                tape.inputs[(i - delay).min(tape.inputs.len() - 1)].map(u32::from)
            };
            if self.applied[i] != expected {
                return Err(format!(
                    "seat {seat} first difference at update {}: {:?} != {expected:?}",
                    i + 1,
                    self.applied[i]
                )
                .into());
            }
        }
        self.confirmed = confirmed;
        self.metrics.verified = confirmed.saturating_sub(delay).min(tape.inputs.len());
        Ok(())
    }
}

#[derive(Serialize)]
struct Row {
    round: u8,
    scenario: Scenario,
    policy: Policy,
    delay: u8,
    frames: usize,
    hz: f64,
    mean_lead: f64,
    peak_lead: usize,
    peers: [Metrics; 2],
}

#[derive(Clone, Copy)]
struct Model {
    scenario: Scenario,
    cost: CorrectionCost,
    capacity: usize,
    saving_us: u64,
    catch_up: usize,
}

fn simulate(tape: &Tape, model: Model, policy: Policy, delay: u8, realtime: bool) -> Result<Row> {
    let Model {
        scenario, capacity, ..
    } = model;
    if model.saving_us > 3_000 {
        return Err("confirmed saving exceeds 3000 us".into());
    }
    if capacity > 4 {
        return Err("input queue capacity exceeds four".into());
    }
    if model.catch_up > MAX_CATCH_UP || (model.catch_up != 0 && (realtime || capacity != 0)) {
        return Err(
            "catch-up requires virtual time, no permanent queue, and a limit of 0 to 3".into(),
        );
    }
    let frames = tape.inputs.len();
    if !(1..=ROUND_LIMIT).contains(&frames) || (realtime && frames > 1200) {
        return Err("invalid recording length".into());
    }
    if matches!(
        (realtime, policy),
        (true, Policy::Free) | (false, Policy::Current)
    ) {
        return Err(
            "the current GGRS pacing control requires real time, free requires virtual time".into(),
        );
    }
    let link = Rc::new(RefCell::new(Link::default()));
    let start = |i, seat| {
        Rollback::start(
            Timeline::default(),
            seat,
            1 - i,
            delay,
            Socket(i, link.clone()),
        )
    };
    let mut sessions = [start(0, Seat::Host)?, start(1, Seat::Guest)?];
    // Synchronize with zero transit time, then start both at the same barrier.
    for attempt in 0..32 {
        let [a, b] = sessions.each_mut().map(|s| s.poll_synchronization());
        if [a?, b?] == [true; 2] {
            break;
        }
        if attempt == 31 {
            return Err("GGRS handshake did not complete".into());
        }
    }
    link.borrow_mut().latency = scenario.latency();
    let mut peers = [Peer::default(), Peer::default()];
    if model.catch_up != 0 {
        for peer in &mut peers {
            peer.metrics.catch_up = Some(CatchUpMetrics::default());
        }
    }
    let mut lead_time = 0i64;
    let mut peak_lead = 0;
    let mut last = 0;
    let mut elapsed = 0;
    let clock = Instant::now();
    let pad = usize::from(delay);
    loop {
        let events = peers.each_ref().map(|p| p.event(model));
        let i = usize::from(events[1].0 < events[0].0);
        let (mut now, dispatch) = events[i];
        if now == u64::MAX {
            break;
        }
        if realtime {
            let due = Duration::from_micros(now);
            std::thread::sleep(due.saturating_sub(clock.elapsed()));
            now = clock.elapsed().as_micros() as u64;
        }
        // Integrate the signed difference over time, not over scheduler turns.
        // Simultaneous dispatches cannot create a lead or an earlier delivery.
        if now > last {
            let [a, b] = peers.each_ref().map(|p| p.dispatched.len().min(frames));
            lead_time += (a as i64 - b as i64) * (now - last) as i64;
            peak_lead = peak_lead.max(a.abs_diff(b));
            last = now;
        }
        let peer = &mut peers[i];
        if dispatch {
            peer.dispatch(now, i, frames, pad, model)?;
            if peer.dispatched.len() <= frames {
                elapsed = elapsed.max(peer.ready);
            }
            // A full queue blocked production. Do not backdate missed samples.
            peer.next = peer.next.max(now);
            continue;
        }
        let session = &mut sessions[i];
        let n = peer.applied.len();
        if peer.wait_start.is_none() {
            // GGRS quality reports and recommendations use wall time. Never
            // treat the CPU time of a virtual sweep as network timing.
            let mut interval = if realtime {
                session.tick_interval().as_micros() as u64
            } else {
                FRAME
            };
            let extra = match policy {
                Policy::Budget if peer.over_budget => FRAME / 8,
                Policy::Trim if peer.consecutive >= 3 => FRAME / 16,
                _ => 0,
            };
            interval = interval.max(FRAME + extra);
            if interval > FRAME && now < peer.deadline {
                peer.pace_start = Some(now);
                peer.next = peer.deadline;
                continue;
            }
            if let Some(start) = peer.pace_start.take()
                && n < frames
            {
                peer.metrics.pace_ms += (now - start) as f64 / 1000.;
            }
            peer.deadline = now + interval;
            peer.sampled.push(now);
        }
        link.borrow_mut().now = now;
        // Repeat the last mask during drain. A fabricated release could
        // otherwise introduce a final correction unrelated to the recording.
        let input = u32::from(tape.inputs[n.min(frames - 1)][i]);
        match session.tick(from_native(input))? {
            Tick::Waiting { rewound } => {
                if now - *peer.wait_start.get_or_insert(now) >= 6_000_000 {
                    return Err(format!("seat {i} stalled at update {n}").into());
                }
                peer.depth = peer.depth.max(rewound);
                peer.next = now + 1_000;
                continue;
            }
            Tick::Advanced { frame, rewound, .. } if frame as usize == n + 1 => {
                peer.depth = peer.depth.max(rewound);
            }
            _ => return Err("unexpected GGRS advance".into()),
        }
        let wait = peer.wait_start.take().map_or(0, |start| now - start);
        let depth = std::mem::take(&mut peer.depth);
        let decision = session.game().decision(n, depth.into(), 0, wait)?;
        peer.submitted.push(input);
        decision.validate(&peer.submitted, pad, i, peer.confirmed, 0)?;
        let from = n - decision.redo.len();
        // Publish only a validated advance, just like the launcher. A wait
        // that rewound GGRS is folded into the next successful decision.
        peer.revise(from);
        peer.applied.truncate(from);
        peer.applied.extend(decision.redo);
        peer.applied.push(decision.next);
        peer.check(i, pad, tape, decision.confirmed)?;
        peer.pending.push_back(now);
        if n < frames
            && now < peer.catch_up.buffer_until
            && let Some(metrics) = &mut peer.metrics.catch_up
        {
            metrics.peak_pending = metrics.peak_pending.max(peer.pending.len());
        }
        if peer.pending.len() == 1 && peer.ready <= now {
            peer.dispatch(now, i, frames, pad, model)?;
            if n < frames {
                elapsed = elapsed.max(peer.ready);
            }
        }
        peer.next = if capacity == 0 && model.catch_up == 0 {
            peer.ready
        } else {
            now + FRAME
        };
        if n < frames {
            peer.sample(pad);
            peer.metrics.waits += usize::from(wait != 0);
            peer.metrics.wait_ms += wait as f64 / 1000.;
            if realtime && n + 1 == frames {
                let rec = session.take_wait_recommendations();
                peer.metrics.recommendations = Some([rec.seen, rec.accepted]);
            }
        }
        if peer.metrics.verified == frames {
            peer.next = u64::MAX;
        } else if n >= frames + pad + MAX_PREDICTION {
            return Err("failed to drain all recorded inputs".into());
        }
    }
    for peer in &peers {
        if peer.dispatched != peer.applied || !peer.pending.is_empty() {
            return Err("native dispatch did not converge to the verified timeline".into());
        }
    }
    Ok(Row {
        round: tape.round,
        scenario,
        policy,
        delay,
        frames,
        hz: frames as f64 * 1e6 / elapsed as f64,
        mean_lead: lead_time as f64 / elapsed as f64,
        peak_lead,
        peers: peers.map(|mut p| {
            p.metrics.mean_unconfirmed /= frames as f64;
            p.metrics.mean_queue_ms /= frames as f64;
            p.metrics.mean_input_ms /= frames as f64;
            p.metrics
        }),
    })
}

fn main() -> Result<()> {
    let request: Request = serde_json::from_reader(std::io::stdin().lock())?;
    let _timer = request.realtime.then(FrameTimer::request);
    let mut rows = Vec::new();
    for tape in &request.rounds {
        for &scenario in &request.scenarios {
            for &delay in &request.delays {
                for &policy in &request.policies {
                    rows.push(
                        simulate(
                            tape,
                            Model {
                                scenario,
                                capacity: request.input_queue,
                                saving_us: request.confirmed_saving_us,
                                cost: request.correction_cost,
                                catch_up: request.catch_up,
                            },
                            policy,
                            delay,
                            request.realtime,
                        )
                        .map_err(|e| {
                            format!(
                                "round {} {scenario:?} {policy:?} delay {delay}: {e}",
                                tape.round
                            )
                        })?,
                    );
                }
            }
        }
    }
    serde_json::to_writer(std::io::stdout().lock(), &rows)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_cost_charges_restore_once_and_only_on_rewind() {
        for (depth, extra) in [(0, 0), (1, 8_600), (8, 37_300)] {
            assert_eq!(
                Scenario::SlowGuest.work(1, 0, depth, CorrectionCost::Dense),
                17_500 + extra
            );
        }
        assert_eq!(CorrectionCost::default().micros(8), 21_000);
        let row = run(
            &tape(600),
            Scenario::SlowGuest,
            Policy::Free,
            0,
            false,
            CorrectionCost::Dense,
        )
        .unwrap();
        assert!(row.peers.iter().all(|p| p.verified == 600));
    }

    fn run(
        tape: &Tape,
        scenario: Scenario,
        policy: Policy,
        delay: u8,
        realtime: bool,
        cost: CorrectionCost,
    ) -> Result<Row> {
        simulate(
            tape,
            Model {
                scenario,
                cost,
                capacity: 0,
                saving_us: 0,
                catch_up: 0,
            },
            policy,
            delay,
            realtime,
        )
    }

    fn tape(n: usize) -> Tape {
        Tape {
            round: 1,
            inputs: (0..n).map(|i| [(i / 5) as u8, (i / 7) as u8]).collect(),
        }
    }

    #[test]
    fn queue_blocks_without_dropping_inputs_and_drains_delayed_changes() {
        let mut inputs = tape(360);
        inputs.inputs[359] = [251, 255];
        for capacity in [0, 1, 2, 4] {
            for delay in [0, 1, 9] {
                let model = Model {
                    scenario: Scenario::Burst,
                    cost: CorrectionCost::Dense,
                    capacity,
                    saving_us: 0,
                    catch_up: 0,
                };
                let row = simulate(&inputs, model, Policy::Free, delay, false).unwrap();
                for p in &row.peers {
                    assert_eq!(p.verified, 360);
                    assert!(p.mean_queue_ms <= p.peak_queue_ms);
                    assert!(usize::from(p.peak_depth) <= MAX_PREDICTION);
                }
                assert_eq!(row.peers[0].peak_queue_ms > 0., capacity > 0);
            }
        }
    }

    #[test]
    fn catch_up_requires_missed_deadline_finished_work_and_streak_budget() {
        let regular = 4 * FRAME;
        let mut clock = CatchUp {
            due: 3 * FRAME + 5,
            finished: 3 * FRAME + 1,
            ..CatchUp::default()
        };
        assert_eq!(clock.dispatch_at(regular, 1), clock.due + 1);
        clock.finished = clock.due + 9;
        assert_eq!(clock.dispatch_at(regular, 1), clock.finished);
        clock.streak = 1;
        assert_eq!(clock.dispatch_at(regular, 1), regular);
        clock.due = regular;
        assert_eq!(clock.dispatch_at(regular, 2), regular);
    }

    #[test]
    fn catch_up_keeps_steady_dispatch_coupled_and_drains_after_a_burst() {
        let model = Model {
            scenario: Scenario::Equal,
            cost: CorrectionCost::Dense,
            capacity: 0,
            saving_us: 0,
            catch_up: 1,
        };
        let mut inputs = Tape {
            round: 1,
            inputs: vec![[0, 0]; 239],
        };
        let steady = simulate(&inputs, model, Policy::Free, 0, false).unwrap();
        assert!((steady.hz - 1e6 / FRAME as f64).abs() < 1e-10);
        for p in steady.peers {
            assert_eq!(p.catch_up.unwrap(), CatchUpMetrics::default());
            assert_eq!(p.peak_input_ms, 0.);
        }
        inputs.inputs[238] = [255, 251];
        let burst = Model {
            scenario: Scenario::Burst,
            ..model
        };
        let row = simulate(&inputs, burst, Policy::Free, 0, false).unwrap();
        let control = simulate(
            &inputs,
            Model {
                catch_up: 0,
                ..burst
            },
            Policy::Free,
            0,
            false,
        )
        .unwrap();
        let host = row.peers[0].catch_up.as_ref().unwrap();
        assert_eq!(
            (
                host.advances,
                host.peak_streak,
                host.peak_pending,
                host.recovered
            ),
            (1, 1, 2, 1)
        );
        assert_eq!(host.peak_recovery_ms, 86.);
        assert_eq!(host.shortened_ms, (FRAME - 8_000) as f64 / 1000.);
        assert!(row.hz > control.hz);
        let host_age = &row.peers[0];
        assert_eq!(host_age.peak_input_ms, (78_000 - FRAME) as f64 / 1000.);
        // Two real samples taken one frame apart during the overrun. The
        // producer resumes at the current deadline, never filling missed slots.
        let total_ms = (78_000 - FRAME + 86_000 - 2 * FRAME) as f64 / 1000.;
        assert!((host_age.mean_input_ms * 239. - total_ms).abs() < 1e-9);
        assert!(row.peers.iter().all(|p| p.verified == 239));

        for scenario in [Scenario::Burst, Scenario::SlowHost, Scenario::SlowGuest] {
            let row = simulate(
                &tape(360),
                Model {
                    scenario,
                    catch_up: 2,
                    ..model
                },
                Policy::Trim,
                9,
                false,
            )
            .unwrap();
            for p in row.peers {
                let metrics = p.catch_up.unwrap();
                assert!(metrics.peak_pending <= 3 && metrics.peak_streak <= 2);
                assert_eq!(p.verified, 360);
            }
        }
    }

    #[test]
    fn revisions_to_pending_inputs_do_not_charge_native_replay() {
        let mut peer = Peer {
            applied: vec![[1, 0], [2, 1], [3, 1]],
            dispatched: vec![[1, 0]],
            pending: VecDeque::from([FRAME, 2 * FRAME]),
            sampled: vec![0, FRAME, 2 * FRAME],
            confirmed: 3,
            ..Peer::default()
        };
        let model = Model {
            scenario: Scenario::Equal,
            cost: CorrectionCost::Dense,
            capacity: 2,
            saving_us: 1000,
            catch_up: 0,
        };
        peer.revise(1);
        peer.dispatch(2 * FRAME, 0, 3, 0, model).unwrap();
        assert_eq!(peer.metrics.replayed, 0);
        assert_eq!(peer.dispatched[1], [2, 1]);
        assert_eq!(peer.metrics.confirmed_dispatches, 1);
        assert_eq!(peer.metrics.peak_queue_ms, FRAME as f64 / 1000.);
        // Preserve even an unchanged prefix of a requested rewind.
        peer.revise(0);
        peer.dispatch(3 * FRAME, 0, 3, 0, model).unwrap();
        assert_eq!(peer.metrics.replayed, 2);
        assert_eq!(peer.metrics.discounted, 0);
    }

    #[test]
    fn delay_ages_source_inputs_not_neutral_padding() {
        let row = run(
            &tape(1),
            Scenario::Equal,
            Policy::Free,
            1,
            false,
            CorrectionCost::Dense,
        )
        .unwrap();
        for p in row.peers {
            assert_eq!(p.mean_input_ms, FRAME as f64 / 1000.);
            assert_eq!(p.mean_queue_ms, 0.);
        }
    }

    #[test]
    fn discount_only_applies_inside_a_known_streak() {
        let model = Model {
            scenario: Scenario::SlowGuest,
            capacity: 0,
            cost: CorrectionCost::Dense,
            saving_us: 1000,
            catch_up: 0,
        };
        let row = simulate(&tape(60), model, Policy::Free, 9, false).unwrap();
        assert_eq!(row.peers[1].discounted, 59);
        assert_eq!(row.peers[1].confirmed_dispatches, 60);
        assert!(row.hz > 59.);
    }

    #[test]
    fn simultaneous_polls_do_not_favor_the_first_caller() {
        let inputs = Tape {
            round: 1,
            inputs: vec![[1, 1]; 90],
        };
        for delay in 0..=9 {
            let row = run(
                &inputs,
                Scenario::Equal,
                Policy::Trim,
                delay,
                false,
                CorrectionCost::Baseline,
            )
            .unwrap();
            assert_eq!(row.peak_lead, 0);
            assert_eq!(row.mean_lead, 0.);
            assert_eq!(row.peers[0], row.peers[1]);
            assert_eq!(row.peers[0].verified, 90);
            assert_eq!(row.peers[0].replayed, 2usize.saturating_sub(delay.into()));
            assert_eq!(row.peers[0].pace_ms, 0.);
        }
    }

    #[test]
    fn drain_keeps_the_last_change_but_excludes_padding() {
        let mut inputs = tape(4);
        inputs.inputs[3] = [255, 1];
        let row = run(
            &inputs,
            Scenario::Asymmetric,
            Policy::Free,
            0,
            false,
            CorrectionCost::Baseline,
        )
        .unwrap();
        for p in row.peers {
            assert_eq!((p.verified, p.replayed, p.corrections), (4, 1, 1));
        }
        let row = run(
            &inputs,
            Scenario::Reverse,
            Policy::Free,
            9,
            false,
            CorrectionCost::Baseline,
        )
        .unwrap();
        assert!(row.peers.iter().all(|p| p.verified == 4 && p.replayed == 0));
    }

    #[test]
    fn swapping_clocks_and_masks_inverts_the_lead() {
        let mut inputs = tape(700);
        let a = run(
            &inputs,
            Scenario::SlowHost,
            Policy::Free,
            0,
            false,
            CorrectionCost::Baseline,
        )
        .unwrap();
        for pair in &mut inputs.inputs {
            pair.swap(0, 1);
        }
        let b = run(
            &inputs,
            Scenario::SlowGuest,
            Policy::Free,
            0,
            false,
            CorrectionCost::Baseline,
        )
        .unwrap();
        assert!(a.mean_lead < 0.);
        assert_eq!(a.mean_lead, -b.mean_lead);
        assert_eq!(a.peers[0], b.peers[1]);
        assert_eq!(a.peers[1], b.peers[0]);
    }

    #[test]
    fn virtual_sweep_drains_both_seats_and_respects_prediction_limit() {
        let inputs = tape(480);
        for scenario in [Scenario::Burst, Scenario::SlowGuest, Scenario::Reverse] {
            for policy in [Policy::Free, Policy::Budget, Policy::Trim] {
                let row = run(
                    &inputs,
                    scenario,
                    policy,
                    1,
                    false,
                    CorrectionCost::Baseline,
                )
                .unwrap();
                for p in row.peers {
                    assert_eq!(p.verified, 480);
                    assert!(p.replayed >= p.corrections);
                    assert!(usize::from(p.peak_depth) <= MAX_PREDICTION);
                }
            }
        }
        assert!(
            run(
                &inputs,
                Scenario::Equal,
                Policy::Current,
                0,
                false,
                CorrectionCost::Baseline
            )
            .is_err()
        );
    }

    #[test]
    fn trim_limits_drift_without_pacing_the_slow_seat() {
        let inputs = tape(600);
        for (scenario, slow) in [(Scenario::SlowHost, 0), (Scenario::SlowGuest, 1)] {
            let free = run(
                &inputs,
                scenario,
                Policy::Free,
                2,
                false,
                CorrectionCost::Baseline,
            )
            .unwrap();
            let trim = run(
                &inputs,
                scenario,
                Policy::Trim,
                2,
                false,
                CorrectionCost::Baseline,
            )
            .unwrap();
            let fast = 1 - slow;
            assert_eq!(trim.peers[slow].pace_ms, 0.);
            assert!(trim.peers[fast].pace_ms > 0.);
            assert!(trim.mean_lead.abs() < free.mean_lead.abs());
            assert!(trim.peers[fast].replayed < free.peers[fast].replayed);
            assert!(trim.peers[fast].peak_depth < free.peers[fast].peak_depth);
        }
    }

    #[test]
    fn rejects_a_bad_confirmed_mask_at_its_delayed_index() {
        let mut p = Peer {
            applied: vec![[0; 2], [0, 1]],
            ..Peer::default()
        };
        let err = p.check(0, 1, &tape(1), 2).unwrap_err();
        assert!(err.to_string().contains("update 2"));
    }
}
