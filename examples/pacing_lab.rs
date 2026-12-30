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
    // Wall-clock estimates are meaningless in virtual runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    recommendations: Option<[u64; 2]>,
}

#[derive(Default)]
struct Peer {
    submitted: Vec<u32>,
    applied: Vec<[u32; 2]>,
    confirmed: usize,
    next: u64,
    deadline: u64,
    wait_start: Option<u64>,
    pace_start: Option<u64>,
    depth: u8,
    consecutive: usize,
    window: usize,
    over_budget: bool,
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

fn run(
    tape: &Tape,
    scenario: Scenario,
    policy: Policy,
    delay: u8,
    realtime: bool,
    cost: CorrectionCost,
) -> Result<Row> {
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
    let mut lead_time = 0i64;
    let mut peak_lead = 0;
    let mut last = 0;
    let mut elapsed = 0;
    let clock = Instant::now();
    let pad = usize::from(delay);
    loop {
        let i = usize::from(peers[1].next < peers[0].next);
        let mut now = peers[i].next;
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
            let [a, b] = peers.each_ref().map(|p| p.applied.len().min(frames));
            lead_time += (a as i64 - b as i64) * (now - last) as i64;
            peak_lead = peak_lead.max(a.abs_diff(b));
            last = now;
        }
        let peer = &mut peers[i];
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
        peer.applied.truncate(from);
        peer.applied.extend(decision.redo);
        peer.applied.push(decision.next);
        peer.check(i, pad, tape, decision.confirmed)?;
        // Count only the part of each replay inside the delayed source, even
        // when the last late packet is processed on a drain poll.
        let width = n.min(frames + pad).saturating_sub(from.max(pad));
        if width > 0 {
            peer.metrics.corrections += 1;
            peer.metrics.replayed += width;
            peer.metrics.peak_depth = peer.metrics.peak_depth.max(width as u8);
        }
        peer.next = now + FRAME.max(scenario.work(i, n, depth, cost));
        if n < frames {
            peer.sample(pad);
            peer.metrics.waits += usize::from(wait != 0);
            peer.metrics.wait_ms += wait as f64 / 1000.;
            elapsed = elapsed.max(peer.next);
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
                        run(
                            tape,
                            scenario,
                            policy,
                            delay,
                            request.realtime,
                            request.correction_cost,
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

    fn tape(n: usize) -> Tape {
        Tape {
            round: 1,
            inputs: (0..n).map(|i| [(i / 5) as u8, (i / 7) as u8]).collect(),
        }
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
