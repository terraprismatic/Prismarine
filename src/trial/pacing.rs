use super::{PacingWindow, Result};
use prismarine_rollback::{FPS, Rollback, Seat};
use prismarine_th19::simulation::Timeline;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::time::sleep_until;

type Session = Rollback<Timeline, usize>;
const FRAME: Duration = Duration::from_nanos(1_000_000_000_u64.div_ceil(FPS as u64));
// Allow the leader to shed one frame over about three updates. A smaller
// trim couldn't close the gap against a sustained 19 ms producer. Arriving
// inputs can cancel the hold before this deadline.
const TRIM: Duration = Duration::from_millis(6);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scheduler {
    Legacy,
    Pump,
    Balanced,
}

impl Scheduler {
    pub(super) fn configure(profile: bool, seat: Seat) -> Result<(Self, bool)> {
        if !profile {
            return Ok((Self::Balanced, false));
        }
        let policy = match std::env::var("PRISMARINE_REPLAY_SCHEDULER").as_deref() {
            Ok("legacy") => Self::Legacy,
            Ok("pump") => Self::Pump,
            Ok("balanced") | Err(_) => Self::Balanced,
            _ => return Err("Unknown replay scheduler".into()),
        };
        let stall = match std::env::var("PRISMARINE_REPLAY_STALL_SEAT").as_deref() {
            Ok("host") => seat == Seat::Host,
            Ok("guest") => seat == Seat::Guest,
            Err(_) => false,
            _ => return Err("Unknown replay stall seat".into()),
        };
        Ok((policy, stall))
    }
}

// Delay availability, not input sampling. One impulse, a slow producer,
// then three seconds without intervention in each six-second replay cycle.
pub(super) fn stall_floor(index: usize) -> Duration {
    Duration::from_millis(match index % 360 {
        60 => 100,
        61..180 => 19,
        _ => 0,
    })
}

pub(super) struct InputPump {
    pub(super) policy: Scheduler,
    pub(super) ready: Arc<Notify>,
    // Only the synthetic transport has a second delivery deadline.
    pub(super) delivery: Option<Arc<Mutex<Option<Instant>>>>,
}

impl InputPump {
    pub(super) async fn incoming(&self) {
        let due = self
            .delivery
            .as_ref()
            .and_then(|next| *next.lock().unwrap());
        if let Some(at) = due {
            tokio::select! {
                _ = sleep_until(at.into()) => {},
                _ = self.ready.notified() => {},
            }
        } else {
            self.ready.notified().await;
        }
    }

    // Keep the same IPC future pinned: a length-prefixed read/write is not
    // cancellation safe. The socket can ACK traffic but never advance TH19.
    pub(super) async fn during<T>(
        &self,
        session: &mut Session,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        if self.policy == Scheduler::Legacy {
            return work.await;
        }
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                result = &mut work => return result,
                _ = self.incoming() => { session.poll_synchronization()?; }
                _ = tokio::time::sleep(Duration::from_millis(50)) => { session.poll_synchronization()?; }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Pacer {
    deadline: Option<Instant>,
}

impl Pacer {
    // TH19 can absorb short sleeps inside the render budget. Pace the
    // interval between submissions instead. Keep the previous deadline on
    // late wakes, but never carry a missed interval into a later frame.
    fn plan(&mut self, now: Instant, leading: bool) -> Duration {
        let due = self.deadline.unwrap_or(now);
        let requested = if leading {
            due.saturating_duration_since(now)
        } else {
            Duration::ZERO
        };
        self.deadline = Some(if leading {
            due.max(now) + FRAME + TRIM
        } else {
            now + FRAME
        });
        requested
    }

    pub(super) async fn pace(
        &mut self,
        pump: &InputPump,
        session: &mut Session,
        delay: u8,
        metrics: &mut PacingWindow,
    ) -> Result<()> {
        let balanced = pump.policy == Scheduler::Balanced;
        if balanced {
            session.poll_synchronization()?;
        }
        let start = Instant::now();
        let requested = if balanced {
            self.plan(start, session.should_trim_lead(delay))
        } else if session.tick_interval() > FRAME {
            self.deadline
                .unwrap_or(start)
                .saturating_duration_since(start)
        } else {
            Duration::ZERO
        };
        if !requested.is_zero() {
            let end = start + requested;
            loop {
                tokio::select! {
                    biased;
                    _ = sleep_until(end.into()) => break,
                    _ = pump.incoming(), if pump.policy != Scheduler::Legacy => {
                        session.poll_synchronization()?;
                        if balanced && !session.should_trim_lead(delay) {
                            self.deadline = Some(Instant::now() + FRAME);
                            break;
                        }
                    }
                }
            }
            let actual = start.elapsed();
            metrics.record_sleep(requested, actual);
        }
        if !balanced {
            self.deadline = Some(Instant::now() + session.tick_interval());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod clock_tests {
    use super::*;

    #[test]
    fn reversed_lead_and_missed_deadlines_stop_pacing() {
        let mut p = Pacer::default();
        let start = Instant::now();
        assert!(p.plan(start, true).is_zero());
        assert_eq!(p.plan(start + FRAME, true), TRIM);
        assert!(p.plan(start + FRAME * 2, false).is_zero());
        assert!(p.plan(start + FRAME * 5, true).is_zero());
    }

    #[test]
    fn timer_overshoot_is_charged_against_later_trims() {
        let mut p = Pacer::default();
        let start = Instant::now();
        p.plan(start, true);
        let due = start + FRAME + TRIM;
        assert_eq!(p.plan(start + FRAME, true), TRIM);
        assert_eq!(p.plan(due + FRAME + TRIM / 2, true), TRIM / 2);
    }

    #[test]
    fn stall_schedule_leaves_recovery_unmodified() {
        let ms = |i| stall_floor(i).as_millis();
        assert_eq!(
            [59, 60, 61, 179, 180, 359, 420].map(ms),
            [0, 100, 19, 19, 0, 0, 100]
        );
    }
}
