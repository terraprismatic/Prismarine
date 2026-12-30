# Diagnosing TH19 rollback

Start with the two original [private trial](private-trial.md) ZIPs. The first
confirmed difference and the event that stopped the game can have separate
causes. Record both, including the round.

## Single-game replay viewer

For user instructions see [Replays](private-trial.md#replays). Unlike the
paired rollback lab, this mode needs one seat's completed log and one TH19.
`prismarine-versus.exe --import-replays PATH.zip` imports without launching.
To exercise the newest entry on an isolated standalone install, set
`PRISMARINE_TH19` to that install and `PRISMARINE_MENU_TEST_REPLAYS=watch`
then run the packaged `prismarine-versus.exe --menu-test`. Use `1` instead
of `watch` for navigation only (replay browser at steps 8–10). Both options
are test-only. Do not run concurrent tests in that installation.

The PMR v1 simulation profile is `th19-v1.10c-arena-1`, recorded by the
native adapter on each `network_start`. Only older logs without this field
fall back to the build line in the session ZIP. Non-arena builds, unmarked
legacy logs and the first pre-isolation arena package are not supported:
loading animations could change the wave RNG between rounds. See the
[historical replay experiment](native-rollback.md#can-cosmetic-rng-use-a-separate-stream) for why a
fixed number of extra draws isn't a general fix.

A `.pmr` v1 stores a local session ID, match number, recording timestamp,
opponent, confirmed rematch counters if applicable, picks and per-round
seeds, applied input pairs, result and victory masks. The file digest catches
accidental damage, not forgery. A local import is not peer verification.
The menu uses content IDs, never pathnames. The match uses a local bridge,
no signaling, no predictions and no second application of the original delay.
TH19 initializes both native selectors and then automatically confirms them.
The initial state check includes the two enemy counters. Each block of up to
60 updates covers **every** compact world and ECL digest, including the final
partial block. A mismatch stops playback. For the exact divergent frame or
network pacing, use the original paired ZIPs, not a recording of the viewer.

## Offline triage

Run `python -B scripts/triage-versus.py HOST.zip GUEST.zip` (omit the guest
argument for a combined ZIP). Add `--json` for selections, seeds, depth
histograms, correction costs, nearby worlds and per-seat stop evidence.
Exit zero requires successful verification. A matching prefix excludes the
first bad world or delayed input; it does not establish a completed match.
Missing session metadata is unknown, not evidence of matching binaries.
Categories describe observations, not proof of root cause. In particular,
different initial RNG values do not identify the consumer.

Timing fields are independent sums divided by the number of applied ticks
in corrections logging that field. Do not add overlapping timers. Compare
only like workloads. Pacing uses positive poll intervals after the first poll.

### Compare rollback pressure between seats

`triage-versus.py` reports per-seat `pressure` for each round. Count actual
passes and replayed ticks from `network_corrected.applied`, not just tick
histograms: a correction can precede the final result instead of another
`network_tick`. Replaying the same index twice counts twice. Remote changes
count transitions of the opposing player's finalized mask from initial neutral,
not the number of changed bits or how many packets arrived.

At poll index `n`, subtract the cumulative number of finalized worlds through
that poll from `n` to count **prior** updates still unconfirmed. This is a local
backlog, not one-way latency or proof of a clock lead. `median_plain_us` is
`network_tick.total_us` on polls without rewinds, including bridge waits and
checkpoint work but excluding the following game update and draw.

For the input swap, keep the recorded world batches fixed. With repeat-last
prediction the first mask change at zero-based index `i` in a new batch
requires replaying `n - i` updates. Compare only depths of two or more:
the current update cannot have a finalized world until a later poll, so a
one-tick correction is indistinguishable from an on-time change in compact
world batches alone. Exclude result polls, whose worlds stop at the winning
input even if the game corrected later predictions. `swapped_deep_ticks`
substitutes the local mask stream for the remote one on that schedule. It is
withheld if the actual remote stream fails to reproduce a recorded multi-tick
depth (`model_misses`). This is an input-only comparison, not a prediction of
wall-clock performance or gameplay after swapping characters.

In the 11 `5fa9ddd0-arena` pairs the higher-work seat was guest eight times,
host three times, including both directions in Ran mirrors. All regular
multi-tick depths were reproduced; holding confirmation schedules fixed,
swapping streams never reversed the higher-work seat. In Hisami/Biten
`6e92af4339e294f8` host/guest logged 2,150/13,187 replayed ticks, of which
1,526/12,553 were regular multi-tick work, versus 2,020/11,972 modeled after
the swap. The guest's larger backlog persisted across all three rounds.
Across each pair's non-rewind polls the seat replaying more ticks also had
the lower median `total_us`. This implicates relative timing more than input
frequency; these logs alone cannot separate network asymmetry, machine speed
and pacing. Repeat the same picks and delay with host and guest reversed.

### Locate the slowest gameplay window

`verify-versus.py --pacing` scans contiguous 60-update windows independently
for each seat and round. Update labels are one-based. Unlike the launcher's
fixed windows, the slowest window can start at any update. Compare like ranges
before comparing the peers. Times are elapsed microseconds per update.

- `total_us` measures the rollback observer, including the launcher exchange.
  `checkpoint_us` is a subset, from entering capture through schedule checks,
  reading the live stage and any opening reservation. It excludes recaptures.
- `interval_us` and `previous_forward_us` on the **next** tick measure the
  interval between observer entries and the ordinary TH19 update respectively.
  Subtract the observer and forward times from the interval for the residual.
  This includes drawing, logging, scheduling and pacing, not just GPU work.
- Missing measurements are unavailable, not zero. Don't add `local_read_us`
  to these timings: the launcher and game measure overlapping wall time.

### Read the launcher pacing counters

New builds append counters to each complete 60-advance `Frame` line in
`session.txt`. They reset every window, not every second. Compare by round
and frame, not the two machines' wall clocks.

- `ahead=min..max` samples the signed GGRS estimate after each advance.
  Positive means this seat is estimated ahead. GGRS 0.13 averages 30 samples
  and recommends waiting at a lead of at least three frames. `rec=seen/accepted`
  counts the advisories delivered and those passing the legacy sign check.
  The balanced native scheduler uses neither the advisory nor its 48-tick
  timer; see [one-sided stalls](#one-sided-stalls). The pacing lab's
  `current` remains the historical control, not the new live policy.
- `pace_calls` and `pace_us` count and time actual pacing sleeps. An accepted
  advisory does not guarantee a sleep if TH19 already missed the deadline.
  `pace_requested_us` sums the intended holds, `pace_overshoot_us` sums
  positive wake lateness. A hold can also end early on an incoming input.
  `wait_us` totals time in the separate input-wait path (`waits` counts polls).
  Count both paths when evaluating a change, not just blocked advances.
- `hash_send_us` measures time sending the ordered check batches. `rtc_rx_packets`
  counts dequeued datagrams before tag checks; `rtc_rx_queue_total_us` and
  `rtc_rx_queue_max_us` measure local callback-to-dequeue residence, not
  Internet delay. `rtc_tx_queue_peak_us` ends at the start of WebRTC send.
  Check `rtc_rx_queue_drops`, `rtc_tx_queue_drops` and `rtc_tx_send_errors`
  separately. They cannot detect packet loss beyond these local queues.
- `local_read_us` and `peak_local_read_us` measure total and longest wall
  time spent reading the next local TH19 request, including scheduling,
  IPC and decoding. A spike with low `pace_us` and `wait_us` points to
  the local game or bridge; use native profiling to separate rendering,
  simulation and rollback. These are not CPU times.
- `unconfirmed` sums outstanding updates **including** the proposed update
  after each advance. Divide by 60 for a mean. Unlike compact-log prior
  backlog this distinguishes zero from one outstanding tick. `corrected`
  sums ticks requested for replay; the native `network_corrected` events
  establish which passes were actually adopted. `at_cap` counts advances
  ending at eight outstanding inputs, not blocked retries or eight-tick rewinds.

## Multi-match sessions

For `PRISMARINE_REMATCH=1`, [split the session ZIPs](private-trial.md#experimental-rematches-development-builds-only)
before triage. Match 1 starts at the session header. Each `match_begin`
marks the next agreed selection. A numbered `replay_end` after `match_complete`
ends gameplay for that match, not the process. Check the separate post-match
records for `returned_selection`, `rematch_ready`, `rematch_timeout` or a
later `replay_end` error. The source session ID and ordinal remain in the
split header. Do not treat a successful split as a successful verification.

`returned_selection` reports the game's initial cursors, not the restored
choices. Check subsequent `selection` events for the previous fighters and
cards before the next confirmation. Restore steps are generated on both
seats after the menu input queue drains each pair, so they use the cursor
that will actually receive the step. Player input cancels movement for that
seat. Session playback checks both unconfirmed picks at tick 120, before
scripted navigation can mask a restoration failure. If a round stops with `unable to reserve animation groups`,
look for `animation_reservation_failure` and distinguish `group_budget` from
`group_unreadable` before changing memory limits. Successful opening captures
log `animation_reservation.saved_groups`. The 96-group checkpoint ceiling is
separate from the 80-group active scan limit.

In `08400fd4-arena` session `155eac2013d2c5f2`, replay the split fixtures
`06d91479b66a00d8`, `5c62660c7cff9ba9`, `a724cbb22412e3d2` in order. The
third recording ends before R2 input. Local probe `55dcd338f54be624` used
the logged R2 seed and one synthetic neutral pair to satisfy tape validation.
Both seats exhausted the old 80-group limit at frame 90 (group index 161).
Probe `e488d99be4a01e03` reserved 83 groups and reached `network_start`
on both seats. Only the opening checkpoint is evidence for that round;
no R2 gameplay was recorded. Both rematches restored picks at ticks 76 and 97.

At `rematch_ready`, compare `enemy_ids` between peers and track `discarded`,
`discarded_bytes` and `retained_enemies` **per seat** over time. Rejected
predictions can differ; detached storage remains registered across matches,
under the existing 8 MiB limit. Previously freed enemy slots return to the
ready list only after stage teardown and ownership checks. Growth toward the
limit needs investigation, not a registry reset. For a second-game failure,
compare the new selection, seed, equipped cards and initial world before
looking at the first correction.

## Directional microtap comparison

```sh
python -B scripts/compare-microtap.py --pair HOST.zip GUEST.zip --json
```

Repeat `--pair` to pool matches. The script verifies each pair and rejects
any mismatch between repeat-last and the recorded regular rewinds of depth
2 or more. It holds confirmation batches fixed, uses only the confirmed
remote prefix, and changes just the direction nibble. Compact logs cannot
resolve arrivals beyond that prefix or distinguish on-time from one-tick
late inputs. Model those at the logged batch, but exclude ambiguous ticks,
depth-one passes and terminal work from policy scores. A wrong prediction
is one incorrect remote mask at confirmation, not necessarily a new rewind.

Build `08400fd4-arena`, sessions `155eac2013d2c5f2` (`5c62660c7cff9ba9`,
`06d91479b66a00d8`) and `95a9825edf29212c` (`2a730f32b5077656`,
`473f7d513056f594`, `7b3cd866404dc7c5`, `cf5a42d10522898a`,
`f05e1ac62f2dd59b`). Both seats, 248,325 polls, 121,642 scored inputs,
zero control misses. All policies peaked at eight ticks.

| Direction policy | Wrong masks | Rewinds | Replayed ticks |
|---|---:|---:|---:|
| Repeat last | 20,504 | 18,675 | 61,965 |
| `tap-3`: release after two ticks | 20,604 | 18,786 | 62,306 |
| `reference`: release after three | 20,708 | 18,889 | 62,633 |
| `reference-rebase`: also repair stale speculative inputs | 20,700 | 18,889 | 62,634 |

The reference (`96fcf307`) needs three preceding nonzero direction runs of
at most three ticks, with the oldest starting fewer than 32 ticks before the
latest confirmed input. The earlier variant uses runs of at most two ticks
ending within 30 ticks. Both predict neutral movement only while the current
confirmed run is still short. Keep repeat-last: **all seven** matches cost
more replay ticks with each alternative, combining both seats. This is not a
live benchmark of the web runtime or evidence about other players' habits.

## Offline GGRS pacing lab

Use completed trial archives, host first (pass a combined ZIP twice). Cargo
runs the `pacing_lab` example offline, so fetch the locked dependencies first
if needed. Neither TH19 nor a signaling server is required.

```powershell
python -B scripts/pacing-lab.py HOST.zip GUEST.zip
python -B scripts/pacing-lab.py HOST.zip GUEST.zip --round 3 --scenarios slow-host --delays 2 --limit 600 --realtime --policies current trim --json
```

The script checks match IDs, rejects conflicting known builds or adapters,
and verifies the **whole match** before selecting a round or prefix. Each
case starts two fresh `Rollback<Timeline, usize>` peers. They exchange GGRS
messages over an in-memory link and submit the original raw controls, not
already delayed masks. Each peer validates its decisions, replaces corrected
inputs and checks every newly confirmed pair against the source with the
chosen delay. The drain holds the last input so it cannot invent a release.
A missing row or unverified source input fails the run.

### Clocks and controls

- By default, virtual time runs every round, six scenarios, delays 0, 1 and 2
  (selectable through 9), and `free`, `budget`, `trim`. `free` keeps prediction
  limits and input waits but adds **no** pacing. It is not the launcher policy.
- GGRS uses a wall clock for RTT and quality reports. To measure its pacing,
  use `--realtime` with one round, scenario and delay, and `--limit` from 1
  through 1200. `current` uses the driver's interval and launcher deadline rule.
  Both experiments keep that interval as a minimum in real time. Run on an
  idle machine and reverse policy order to check for scheduling effects.
- The experiments target `max(2 - delay, 0)` unconfirmed updates, specific to
  this 50 ms RTT. `budget` adds 1/8 of a frame when the previous 30-update
  block averaged more than half a tick above target. `trim` adds 1/16 after
  three consecutive over-target updates and stops requesting extra time as
  soon as the backlog recovers. Neither experiment changes playable builds.

`equal` models 8 ms of work per seat and 25 ms transit each way. `slow-host`
and `slow-guest` raise one seat to 17.5 ms; `burst` raises every 120th host
update to 78 ms. `asymmetric` changes host→guest / guest→host transit to
40/10 ms and `reverse` to 10/40 ms. A correction costs an extra 1 ms plus
2.5 ms per replayed tick. These are assumptions, not native measurements.
`--correction-cost dense` replaces only the correction term with 4.5 ms
plus 4.1 ms per replayed tick, rounded from R2 restore + verify and update
+ recapture in `7f51a4e4ad48d194`. The default is `baseline`.
The next poll follows the longer of work and one 60 Hz frame, subject to
pacing deadlines. Prediction waits retry every millisecond.

Mean lead is time-weighted (positive = host ahead); peak lead is absolute.
Read each seat's correction count alongside replayed ticks and peak depth:
shallower rewinds can save work even if corrections remain frequent. Replay
counts include late corrections to delayed source inputs, not synthetic
padding. Modeled Hz, wait and pacing times cover submission, not drain.
`--json` also reports mean unconfirmed updates, verification counts, waits
and, in real time, recommendations `[seen, accepted]`.

### Continuous trial timing comparison

See the [TH19 web beta comparison](th19-eagler.md) for the speculative-only
checkpoint policy and how to recover on-time input counts from paired logs.

All nine `08400fd4-arena` matches used delay zero. Across sessions
`155eac2013d2c5f2`, `2fd601ccd6e7a3bd` and `95a9825edf29212c` the host
replayed 66,366 ticks vs 6,357 on the guest (includes two interrupted
matches). Swapping masks on the observed confirmation schedules reproduced
the same higher-work seat in every match, with zero original-model misses.
This is not a universal host bias; see the earlier `5fa9ddd0-arena` pairs.

Both fixtures below passed 72 virtual cases each (`--correction-cost dense
--policies free trim`, all rounds). Shown: host/guest replay ticks summed
across rounds, `free`, delay 0. These are input checks, not native hashes.

| Match | Internet | Equal | Slow guest | Reverse transit |
|---|---:|---:|---:|---:|
| Mamizou/Zanmu `5c62660c7cff9ba9` | 7066/903 | 4397/4012 | 7616/1177 | 4429/4035 |
| Reimu/Marisa `06d91479b66a00d8` | 9598/1866 | 5902/5789 | 10114/1524 | 5925/5802 |

A slower guest alone can produce similar skew in this model. That does not
identify its cause online. In Mamizou/Zanmu R1 updates 7261–7320 the host
replayed 117 ticks, paced 63 ms and waited 93 ms; the guest logged zero
for all three at 33.4 Hz. Compare reversed seats with forward timing and
real-time `current` before changing live delay or pacing.

### Bounded input production and confirmed capture experiments

`--input-queue N` allows up to N (0–4) pending advances between GGRS
and modeled native dispatch. Zero couples them as before. A separate 60 Hz
producer reads the next recorded mask only when there is space. It never
backdates samples after blocking. Only successful validated decisions are
published; a rewind while waiting is included with the next advance. Updates
still pending consume the corrected pair, while an already dispatched suffix
is repaired from the earliest requested rewind. Dispatch must drain and
converge to the verified timeline. There is no faster-than-60-Hz native
catch-up or change to live input sampling. Lead and Hz follow native dispatch,
`mean_unconfirmed` follows the producer. JSON queue residence measures time
from publication to dispatch. Input age measures first submission attempt to
corresponding delayed source dispatch, including prediction waits and delay,
not time before sampling, rendering, or end-to-end controller latency.

`--confirmed-saving-us N` subtracts a hypothetical 0–3000 us of work only
when both this dispatch and the previous one were known at their respective
dispatches, without a current rewind. It never discounts a recapture. This
assumes a way to know the next decision before finishing capture; the native
observer currently captures first. It is a sensitivity test, not proof that
those checkpoints can be dropped. A shorter job already under the 60 Hz
floor changes neither its next deadline nor throughput.

On `08400fd4-arena` matches `5c62660c7cff9ba9` and `06d91479b66a00d8`,
use `--limit 1080 --correction-cost dense --policies free --delays 0 1
--json` with each setting below. Each row aggregates 24 cases (two rounds
per match, six scenarios). Hz and age are unweighted means, ticks summed.
The dense cost is applied even to light sections of the source inputs.

| Change from coupled delay 0 | Model Hz | Replayed ticks | Mean input age ms |
|---|---:|---:|---:|
| None | 57.11 | 13818 | <0.01 |
| Queue 1 | 57.09 | 13884 | 16.80 |
| Queue 2 | 58.65 | 8322 | 27.95 |
| Queue 4 | 58.67 | 7853 | 40.41 |
| Delay 1, coupled | 58.73 | 8021 | 17.03 |
| Known saving 1000 us | 57.28 | 13697 | <0.01 |
| Known saving 2000 us | 57.28 | 13691 | <0.01 |

Mamizou/Zanmu R2, `--realtime --policies current --scenarios slow-guest
--limit 360 --round 2 --correction-cost dense`, repeated in reverse order:
control 54.11/54.02 Hz, queue 2 55.83/55.77, delay 1 55.91/55.89,
1000 us saving 54.35/54.38. No GGRS wait recommendations fired. Queue 2
aged inputs by 32.7–34.8 ms on average versus 17.8–17.9 with delay 1.
Do not ship a permanent queue on these results.

### Temporary buffering with catch-up

Use the same two recordings and 1,080-submission dense `free` sweep above
with `--delays 0 --catch-up N` (virtual only, no `--input-queue`). Zero
is the coupled control. During a job that overruns the frame budget, the
producer can queue up to N+1 decisions at the usual cadence. At the end
of the job dispatch drains without refilling. Only overdue work can shorten
up to N consecutive gaps; every update pays full work, with no assumed
render saving. Queue recovery measures time from the triggering dispatch
until the last queued decision starts, not return to the original schedule.
Changing N also changes capacity. A sample due exactly at job completion
is not buffered; dispatch itself does not poll the network.

| Catch-up cap | Model Hz | Replay ticks | Mean / peak age ms | Burst-only Hz | Burst-only ticks |
|---|---:|---:|---:|---:|---:|
| Off | 57.107 | 13818 | 0.003 / 27.0 | 57.100 | 2197 |
| 1 | 57.128 | 13885 | 0.720 / 74.0 | 57.207 | 2225 |
| 2 | 57.154 | 13850 | 0.738 / 74.0 | 57.365 | 2190 |
| 3 | 57.179 | 13846 | 0.756 / 74.0 | 57.511 | 2186 |
| Off, delay 1 | 58.728 | 8021 | 17.028 / 86.6 | 58.187 | 1306 |

All 120 cases verified both input streams (24 per row, four burst cases
per row). Cap 3 shortened 118 gaps, 92 in bursts. It barely changed replay
work or overall throughput. Input age starts at first submission attempt:
it excludes time **before** sampling while blocked. This does not justify
moving live device polling off the native dispatch path.

### Recorded controls

On `5fa9ddd0-arena`, the default virtual sweeps verified both peers in all
162 Hisami/Biten (`6e92af4339e294f8`) and 108 Ran/Ran (`f2168e1405593754`)
cases. More pacing was not always better: on Hisami/Biten `reverse` at delay
1, `free`, `budget` and `trim` replayed 8,649, 12,613 and 9,442 ticks across
both seats and all rounds. `budget` also reduced modeled Hz from 60 to 56.46.

Real-time samples below use the first 600 submissions of Hisami/Biten round
3. Each pair of values is **current → trim**, regardless of execution order.

| Scenario | Delay | Total replayed ticks | Peak rewind | Modeled Hz |
|---|---:|---:|---:|---:|
| Equal | 0 | 278 → 278 | 2 → 2 | 58.74 → 58.77 |
| Slow host | 0 | 349 → 277 | 6 → 3 | 56.03 → 55.28 |
| Slow host | 2 | 254 → 76 | 4 → 1 | 56.03 → 55.98 |
| Slow guest, trim first | 2 | 200 → 56 | 4 → 1 | 55.95 → 55.97 |
| Slow guest, current first | 2 | 207 → 57 | 4 → 1 | 55.94 → 55.92 |

At delay 2 with a slow host, guest corrections only fell from 79 to 76.
Most of the reduction came from shorter rewinds. At delay 0, fewer replays
came at a throughput cost. This single-thread scheduler does not reproduce
native world restoration, rendering, jitter or loss. **Modeled Hz is not
TH19 FPS.** Check variable latency and native correction costs before using
backlog as a live pacing signal.

## Native replay batches

For a quick paced pressure check, `--prefix N` on `scripts/replay-trial.py`
requires a verified shared first-round prefix, not recovered predictions.
Omit `--game` for a dry run. Both replay seats must also match the original
through N. The local runner adds a 120-update neutral tail and drains; the
profile includes these, the source comparison does not. Do not combine with
movement, loading or post-match probes.

```sh
PRISMARINE_ENEMY_ARENA=1 PRISMARINE_REPLAY_PROFILE_CHECKPOINTS=1 python -B scripts/replay-trial.py games/new_gamess/e57f8d584ad1f0f2-logs-host.zip games/new_gamess/e57f8d584ad1f0f2-logs-guest.zip --prefix 1080 --game target/phase1-clean-13922 --profile
```

Yuuma/Saki `06668e5f` stopped later at frame 3138 (animation validation);
this prefix does not test that stop. Native `f5abbd5` retains full player
objects but avoids rereading their prefixes during stage capture. Both
`016eee13936020bb` (75 ms added each way, 960/1159 corrected ticks) and
`ef2cc7c6d9f3f52d` (`--no-added-latency`, 192/1) matched all 1080 inputs
and hashes. In the first 1080 regular polls, count consecutive known pairs
where `confirmed[seat] > index` on both and `depths[seat] == 0` on the
second. Pressure yielded 0/0; local yielded 0/1077, with guest median
`checkpoint_us` 1067. This stresses corrections, not the late-game memory
load of dense Mamizou/Zanmu. It is not a before/after capture benchmark.

### Native delay comparison

```sh
PRISMARINE_ENEMY_ARENA=1 PRISMARINE_REPLAY_PROFILE_CHECKPOINTS=1 python -B scripts/replay-trial.py games/new_gamess/1dd5224a6124bfe4-logs-host.zip games/new_gamess/1dd5224a6124bfe4-logs-guest.zip --prefix 2400 --game target/phase1-clean-13922 --profile --latency-ms 25 --input-delay 1
```

Repeat with `--input-delay 0` (default). `--latency-ms` is 0–75, default
75; `--no-added-latency` is equivalent to zero. The delay-1 experiment
requires a paced, single-round profile prefix with a neutral first pair.
The tape stores **applied** pairs. Submit pair i+1 at poll i; GGRS supplies
pair 0. For N source updates the logged submission limit is N+120-delay,
so both treatments require N+120 confirmed updates and end at N+138 polls
unless a result intervenes. Reject non-neutral openings instead of changing
the trajectory (e.g. `e57f8d584ad1f0f2` and `5c62660c7cff9ba9`).

Native `930fe25`, Hisami/Yachie `06668e5f` match `1dd5224a6124bfe4`.
All ten capped runs matched the requested original inputs and world hashes
on both seats. This does not exercise the original round-two allocator stop.
In these historical runs added latency started at the launcher's first poll,
not at transmission. With 25 ms per direction GGRS reported 66–100 ms RTT
in the longer runs; do not interpret this as a controlled 50 ms RTT link.

| Prefix | Added ms each way | Delay 0 replay IDs | Delay 1 replay IDs |
|---|---:|---|---|
| 1080, 0/1 then 1/0 | 25 | `3150702cca3a626e`, `15def277d8edc6e7` | `21be15e2a0abaff4`, `39cd1c6a1189dc14` |
| 2520, 0/1 | 25 | `9100fccf7042ae22` | `10bc6ebf370228fe` |
| 2400, 1/0 | 25 | `8972b7d82682e22f` | `f329b212c6e4ecb0` |
| 1080, 1/0 | 0 | `74bbb6e2e35640b4` | `95cb383ba0140499` |

Compare the first 2,400 updates from **each** longer run, pooling two
repetitions and both seats per delay. Use `depths[seat]` and `total_us`
from polls 0–2399, `interval_us` from polls 1–2400, and the first twenty
120-poll `replay_profile` windows per seat. Exclude the tail, drain and
bot R2 (the 2,520 runs ended with a knockout during the neutral tail).

| Delay | Corrections | Replayed ticks | Correction ms/poll | Observer ms/poll | Hz | p95 / p99 ms | Intervals >25 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| 0 | 1780 | 4467 | 1.517 | 3.809 | 59.54 | 17.43 / 26.62 | 106 / 9600 |
| 1 | 1795 | 2628 | 1.081 | 3.281 | 59.86 | 17.10 / 21.14 | 50 / 9600 |

All runs had zero input waits through the measured windows. Only
`9100fccf7042ae22` logged pacing sleep (823 ms summed). The reverse-order
pair alone still fell from 52 to 25 intervals over 25 ms. At updates
1801–2400, all long intervals followed rewinds (103 → 47); p99 fell from
38.43 to 31.12 ms. Delay reduced **depth**, not correction frequency.
In the short 25 ms trials replay work fell 2032 → 1171 ticks but both
settings were already near 60 Hz. Locally, 380 one-tick rewinds became
zero without improving throughput. One frame costs about 16.7 ms at 60 Hz;
these runs measure simulation timing, not physical input latency. Keep live
defaults unchanged. Next compare manual 0/1 on separate PCs under real
jitter, recording both responsiveness and late-frame counts.

### One-sided stalls

`08400fd4-arena`, session `155eac2013d2c5f2`: in Mamizou/Zanmu
`5c62660c7cff9ba9` R1 updates 7261–7320 the guest slowed to 33.4 Hz without
rewinds, input waits or pacing. The host replayed 117 ticks. In the next 60
updates the host spent 667 ms in 45 pacing sleeps while its estimated lead
went as low as −5. That is elapsed sleep, not necessarily added wall time.
This is evidence of a reversal, not a recurring chain of alternating stalls.
The recordings do not identify what stalled the guest in the first place.

The legacy launcher only serviced GGRS on native dispatch and prediction
waits during gameplay. A wait advisory could extend the submission interval
for 48 updates even after the lead reversed. A slow producer could also leave
the other seat pinned at eight outstanding inputs well after recovering:
when each new packet lets exactly one new dispatch through, neither clock
closes the gap. Sub-millisecond nudges alone can disappear inside TH19's
own frame limiter.

Native rooms now use **balanced**. While waiting on a native request, reply
or hash send, service gameplay notifications and poll at least every 50 ms
when scheduled. Never restart a partial IPC read, submit new controls or
advance gameplay in that path. Before submitting, refresh the remote inputs.
Only pace a positive averaged GGRS lead when the local estimate is ahead,
the remote report is not opposed, and prior outstanding inputs are positive
and together with delay cover at least `ceil(RTT_ms × 60 / 2000)` ticks.
This estimates pressure, not synchronized clocks. Target the previous
submission deadline plus one frame and up to 6 ms extra. Stop on recovery,
including mid-hold on a packet, and skip expired deadlines. TH19 still
samples once per dispatch. No change to delay negotiation, predictions,
eight-frame limit, checkpoint checks, or wire format.

```sh
PRISMARINE_ENEMY_ARENA=1 PRISMARINE_REPLAY_PROFILE_CHECKPOINTS=1 python -B scripts/replay-trial.py target/continuous-analysis/155eac2013d2c5f2/06d91479b66a00d8-logs-host.zip target/continuous-analysis/155eac2013d2c5f2/06d91479b66a00d8-logs-guest.zip --game target/phase1-clean-13922 --profile --prefix 1080 --latency-ms 25 --stall-seat guest --scheduler balanced
```

Repeat with `legacy` (old dispatch/pacing), `pump` (service packets but
retain old pacing), switch the stalled seat, and omit `--stall-seat` for a
clean control. The paced prefix test floors the selected seat's native
request time at 100 ms on zero-based poll 60 of each 360, 19 ms on 61–179,
and leaves 180–359 free to recover. This delays availability, not the game
simulation itself. All policies now start artificial transit at the WebRTC
receive callback, **not first poll**. `--guest-latency-ms` overrides the
receiver delay on the guest; use 10/40 and 40/10 to reverse the link. Do
not compare older latency experiments directly to this harness.

Local tests on `b174ff1` plus scheduler changes, Reimu/Marisa
`06d91479b66a00d8`, 25 ms added per direction, delay 0. Two trials per
stall direction per policy, opposite orders. Each column pools 8,640 seat
updates. All matched both source seats through update 1,080. Use polls
0–1079 for work and 1–1080 for intervals. Exclude neutral tail and drain.
Count `i + 1 - confirmed[seat] == 8` on successful native polls at index `i`;
check each 60-update sum of outstanding inputs against `unconfirmed`.

| Both seats | Legacy | Balanced |
|---|---:|---:|
| Replayed ticks | 3,329 | 2,580 |
| At eight outstanding, slow / recovery | 1,345 / 299 | 99 / 0 |
| Advances with input waits | 1,405 | 7 |
| Input wait + pacing (s) | 17.645 + 10.466 | 0.033 + 21.801 |
| Intervals over 25 ms | 241 | 174 |
| Pooled Hz | 55.26 | 55.31 |

Guest stalled: `a746f2fc6e93f523`, `ee06e9194aa6f0e2` vs
`11c14cfd987090aa`, `82784710953a4539`. Host stalled: `f77038f784dfc736`,
`17eb71e2306e29f7` vs `f091a17beebf4a1f`, `db80299d12ac67d0`.
Pump alone (`f18d66634ff0961d`, guest stalled) lowered guest receive queue
residence from 13.6 ms to 0.046 ms but left 986 vs 988 total replay ticks.
The useful change was pacing on fresh pressure, not just faster ACKs.
Pacing replaces some hard waiting; neither can raise the slower PC's ceiling.

Additional paired checks, both seats pooled, one run per cell. Each matched
its reference inputs and worlds; numbers below are **not** Internet results.
RM = Reimu/Marisa above. HY = Hisami/Yachie `06668e5f` `1dd5224a6124bfe4`.
All use delay zero except the final row. Latency is added ms at host/guest.

| Prefix / stall / latency | Legacy → balanced replay IDs | Replay ticks | >25 ms |
|---|---|---:|---:|
| RM 1080 / none / 25:25 | `ee03ef7eb6735e58` → `4620fd664d3953d5` | 595 → 595 | 1 → 1 |
| RM 1080 / none / 10:40 | `87ff67229d589441` → `507dd1f9dadc2e72` | 553 → 553 | 1 → 1 |
| RM 1080 / none / 40:10 | `f46ae075bba78775` → `95aba18d08be2157` | 634 → 635 | 2 → 1 |
| RM 1080 / guest / 0:0 | `48a0a00e5a07473f` → `adcc559cf38ba568` | 872 → 314 | 76 → 47 |
| Mamizou/Zanmu 1080 / guest / 25:25 | `a64e837d32fb24c3` → `da3828cdc945385f` | 1111 → 734 | 83 → 47 |
| HY 2400 / none / 50:50 | `bd0cb397be34c118` → `58f5bc7c0ff0fa2c` | 3109 → 3048 | 101 → 97 |
| HY 2400 / guest / 25:25 | `511f803608413975` → `d4d7c159fa30d547` | 2528 → 1974 | 219 → 197 |
| HY 1080 / guest / 25:25, delay 1 | `38db906b6653a710` → `62955ce4d2f5be30` | 1019 → 522 | 71 → 56 |

Mamizou/Zanmu uses the combined standalone `7f51a4e4ad48d194` archive
twice. The Internet rematch started with enemy counters `[69140,3605]`,
not standalone `[65545,10]`; the strict original-source check correctly
rejected `da3828cdc945385f` at setup. Both runs matched the standalone
reference instead. On dense HY the guest's long intervals rose 28 → 48
while the host's fell 191 → 149. Check both seats, not just pooled totals.
Next: repeat on separate PCs, reverse seats, compare `at_cap`, long intervals,
queue residence, total waits plus pacing, and perceived control response.

### Batch runner

```powershell
python -B scripts/replay-batch.py HOST.zip GUEST.zip --game target/phase1-clean-13922 --profiles arena arena128 --uncapped
```

Use a clean standalone v1.10c installation. Pass a combined ZIP twice.
The default runs `native` then `arena` (512 slots). `arena128` exercises
fallback. For source `384e6f4c86f094bc`, use `--profiles pressure-damage
pressure pressure128` for the damage arena alone and with each enemy capacity;
the runner adds `pressure-native` as the stressed control. Use `--repeat N`
for a repeated sweep or `--dry-run` to inspect the plan without launching.

One build serves the sequential runs. Each candidate must pass paired triage
and match its first control's finalized host worlds and round outcomes. Check
`target/replay-batch-*/report.json` for flags, archives and failure details.
A failing control invalidates comparisons. Pressure agreement alone does not
prove that a particular rewind path ran; check the damage trace separately.

`--uncapped` is opt-in for both batch and single `replay-trial.py` runs.
The developer adapter reuses the previous real timer sample as the next
frame deadline in the B5FE0 loop during recorded combat only. Menus, loading,
victory and bot-only rematches retain normal pacing. Other display loops
are unsupported: require `replay_uncapped` on both seats in recorded rounds.
The 75 ms simulated packet delay and prediction limits remain active. Faster
polls can change correction depth. Use paced runs for performance comparisons.

## Vary starting cards on recorded controls

`python -B scripts/replay-cards.py HOST.zip GUEST.zip --cards 13 17 --cards 18 23`
prepares a dry run. Use one split match, host first. Each pair uses zero-based
P1 and P2 card IDs (0–38). Add `--run --game target/phase1-clean-13922` to run
sequential uncapped arena trials on a clean standalone copy. Each case writes
`target/replay-cards-*/case-*/report.json` and keeps the local archive.

Only the shared finalized first-round inputs and seed are reused. Compare
peers **within** a case, not to other card pairs. An early agreed knockout is
valid. Count `finalized_recorded_prefix` rather than the neutral tail or bot
rounds. Equipped classes show a card loaded, not that its ability activated.

## Profile a paced recording

Use the same two original ZIPs, same standalone installation, same arena setting
and the same loading mode for both runs. For the three-round Hisami/Biten case
(`5fa9ddd0-arena`, `6e92af4339e294f8`, cards 9/9 internally):

```powershell
$env:PRISMARINE_ENEMY_ARENA = '1'
$pair = @('games/arena1/6e92af4339e294f8-logs-host.zip', 'games/arena1/6e92af4339e294f8-logs-guest.zip')
python -B scripts/replay-trial.py @pair --game target/phase1-clean-13922 --loading-test playable --profile --no-added-latency
python -B scripts/replay-trial.py @pair --game target/phase1-clean-13922 --loading-test playable --profile
```

The first run removes the local harness's extra 75 ms each way, not WebRTC,
GGRS, prediction or checkpointing. Both runs use the recorded delayed inputs.
Check the actual correction counts, not just the requested latency. Compare
only verified runs with matching finalized worlds and outcomes. Run
`python -B scripts/profile-trial.py COMBINED.zip` to reread a profile. The
session log records the artificial latency. Do not use `--uncapped`.

Set `PRISMARINE_REPLAY_PROFILE_CHECKPOINTS=1` with `--profile` to split
`read_stage` time by core snapshot, ECL, animations (including background and
meshes), and other work. Labels distinguish ordinary capture from corrected
recapture. Each average uses its own number of sampled checkpoints. Components
are nested in the corresponding timer, not additional costs.

For sprites, `dirty` counts physical write-watch pages; `candidates` counts
logical pages considered for copying. Their boundaries need not align.
`unchanged` counts candidates shared after comparing equal, not all equal
contents. `detached` counts copied page lists, not pages. Reuse is recycled
destinations divided by copied pages. The profiler samples the first copied
page and every 31st thereafter per lane and window. It compares saved bytes
(not live game memory) at 512, 1024 and 2048 byte boundaries, counting partial
tails exactly. Identical copies count toward avoidable bytes but have no
first differing chunk. Avoidable bytes exclude pages already shared and do
not predict elapsed time or metadata costs.

Paced stock Mamizou/Zanmu `5c62660c7cff9ba9` (source `08400fd4-arena`,
base `77646b2`, control `ec1c012c129d8c5c`): raising the spare pool from
16 to 48 MiB (`79fa336bf82436a1`) improved round-two recapture reuse from
45/39% to 80/76% but not time on both seats. A fixed SSE2 page copy
(`ddc84eaf65794418`) also failed to improve on the system copy. Neither
change was retained. Sample run `cfc242aa8c12ce98` found 49% of round-two
recapture sprite bytes avoidable at 1 KiB and 68% at 512 B.

Sprite-only subdivision trials on `72dc0ab` kept the 4 KiB Windows watch
and a combined 16 MiB recycle budget. Same paced fixture and profiler as
above. Values are host/guest; MB is decimal. Capture is per poll,
recapture per corrected tick and restore includes verification per correction.

| Sprite size / replay | R1 recapture ms | R2 copied MB | R2 capture ms | R2 recapture ms | R2 restore ms |
| --- | --- | --- | --- | --- | --- |
| 1 KiB `952b69cb3c8c6840` | 2.517/2.583 | 2.32/2.23 | 3.877/3.964 | 3.353/3.413 | 4.388/4.341 |
| 2 KiB `96e994525712e49f` | 2.386/2.465 | 3.40/3.25 | 3.323/3.473 | 3.007/3.073 | 4.569/4.329 |
| 4 KiB repeat `44f6d889d65fcf92` | 2.300/2.356 | 4.63/4.40 | 3.286/3.469 | 3.043/3.069 | 4.670/4.401 |

All three matched `cfc242aa8c12ce98` on 13,986 finalized inputs and hashes.
At 1 KiB, host R2 candidates rose from 1,580 to 5,063 per recapture and
changed pages from 1,133 to 2,271. Halving bytes did not offset the extra
work. At 2 KiB the apparent R2 advantage over the first control largely
vanished on repeat, and R1 slowed on both seats. Retain 4 KiB. These are
profiled runs, not isolated CPU timings: correction depths vary and the
profiler samples by page count. Before trying smaller units again, measure
a design that avoids separate allocation and reference counting per unit.

A second experiment on `830735e` pooled changed full sprite pages in
16-slot slabs (4 KiB slots, 64 MiB slab payload cap, heap fallback). Each
slot had its own reference count and shared slab owner. Initial reservations,
short tails and other regions stayed on the existing heap path. Same paced
fixture and profiler; compare each seat with the fresh control, not the
number of corrections alone:

| Replay | R2 reuse | R1 recapture ms | R2 capture ms | R2 recapture ms | R2 restore + verify ms |
| --- | --- | --- | --- | --- | --- |
| Slab `86c3440400add6dc` | 85/80% | 2.422/2.439 | 3.581/3.533 | 3.189/3.226 | 4.693/4.814 |
| Control `7f51a4e4ad48d194` | 44/40% | 2.333/2.392 | 3.333/3.431 | 3.044/3.087 | 4.602/4.399 |

Both matched `44f6d889d65fcf92` on all 13,986 finalized inputs and hashes.
The prototype retained peak slab storage and did not improve capture time;
it was removed. This tested allocator reuse, not removal of per-page counts.

The source Internet match had 1,269/302 corrections in R1 and 1,057/225
in R2. During the overlapping slowest R1 windows (P1 updates 7251–7310,
P2 7241–7300), observer time averaged 20.29/7.22 ms and time outside the
observer 12.22/24.29 ms. The source lacks forward timing. Do not infer
which peer initiated the slowdown or attribute the residual to rendering.
Next compare corrected ticks, lead and waits under reversed seats with
forward timing enabled; the local paced replay did not reproduce that skew.

**Direct sprite copies during correction.** Use the [native delay
command](#native-delay-comparison) with `--input-delay 0` and `--latency-ms`
25 or 50. Native control `c82bad5` and local variants, source `06668e5f`
Hisami/Yachie `1dd5224a6124bfe4`. Both seats matched all 2,400 original
finalized input pairs and world hashes in each of eight runs. Use the first
20 full profile windows per seat, no neutral tail or drain. Times below are
ms per checkpoint, except correction (ms per poll); blocks is part of
recapture. Long intervals use polls 1–2400. Latency is injected each way,
not measured RTT.

| Added ms | Policy / replay | Corrected ticks | Live | Recapture | Blocks | Correction | >25 ms |
|---|---|---:|---:|---:|---:|---:|---:|
| 25 | Control `ccd0cf384dffd0af` | 2263 | 1.432 | 1.256 | 0.455 | 1.498 | 52 |
| 25 | Copy then compare `32371838759ebba2` | 2279 | 1.550 | 1.267 | 0.451 | 1.550 | 55 |
| 25 | Direct both `21713ba063d8baa7` | 2262 | 1.410 | 1.210 | 0.408 | 1.482 | 50 |
| 25 | Direct corrected `a3407e6a68875556` | 2252 | 1.435 | 1.208 | 0.407 | 1.464 | 53 |
| 50 | Control `40e2336702703608` | 3363 | 1.455 | 1.286 | 0.469 | 2.011 | 107 |
| 50 | Direct corrected `724588e377d6cd6a` | 3495 | 1.532 | 1.220 | 0.415 | 2.042 | 114 |
| 50 | Direct corrected `89cec5e541c16e27` | 3335 | 1.457 | 1.257 | 0.429 | 1.987 | 105 |
| 50 | Control `6c08435b5f2bf4e1` | 3377 | 1.437 | 1.276 | 0.469 | 2.018 | 109 |

Copying into private storage before comparing every candidate did not help.
Instead, directly save full 4 KiB sprite pages when both overlapping physical
pages were written. This can copy identical bytes; it never assumes inequality
at restore. Keep byte comparisons for partial coverage, tails and unwatched
blocks, and retain the same watch baseline, intermediate checkpoints and
verification. Limit direct copies to corrections: applying them to live frames
increased live sprite bytes from 3.35 to 3.67 MB per capture at updates
1801–2400. At 50 ms, pooling in both orders, corrected sprite bytes rose
1.7% (2.466 to 2.507 MB), block time fell 10.0% and recapture fell 3.4%
(1.281 to 1.238 ms). Correction time per poll stayed near 2.015 ms and long
intervals were 216 vs 219. This is a component saving, not a demonstrated
frame-rate gain. Check a second dense fixture and memory pressure before
expanding the policy. This prefix does not reach the original R2 stop.

Only `trial-replay` records `replay_profile` windows (120 polls plus a final
partial window per recorded round). The final result poll has a checkpoint
but no forward tick. Timings are elapsed time, not CPU samples. The report
weights each total by its own event count rather than averaging windows.

- `capture` measures the live `read_stage`; `world` covers confirmed-world
  collection and checks. `bridge` includes time waiting for the launcher.
- `forward` measures TH19's normal update after the rollback observer. It
  excludes rendering and frame pacing. It is not an unmodified-game baseline.
- `correction` includes preflight, restore, page verification, corrected ticks,
  recaptures and adoption. `verify` is the page comparisons only. `resim`
  includes input handling, callbacks and tick bookkeeping but not `recapture`.
- Callback timing is **resimulation only**. Occurrences 0/1 are dispatch
  order within a priority, not inferred player identities. Priority 21 is
  emulated; a cut-in can stop dispatch at priority 19. Missing calls are not
  zero-cost samples. Allocation/free hook timings are inclusive, including
  reuse or deferral, not time in the CRT alone. Scope counts measure polygon
  queries and reuse of complete edge lists, not collision answers or time.

Do not sum nested timers. Use the following poll's `interval_us` for pacing.
For example, in the original Hisami/Biten guest round 3, 900/900 intervals
above 25 ms after rewinds had a preceding `total_us` above 16.67 ms, versus
386/1196 without rewinds. The remaining interval includes the game update,
drawing, logging and pacing; it cannot be attributed to scope collisions.

## Replay consecutive native matches

Give `scripts/replay-session.py` ordered host/guest pairs, one pair per
match. Omit `--game` to validate the tapes without launching. For example:

```powershell
python -B scripts/replay-session.py HOST1.zip GUEST1.zip HOST2.zip GUEST2.zip --game target/phase1-clean-13922 --uncapped
```

The developer adapter reuses one socket and both native processes, drives
normal selection with each tape's picks and uses the archived round seeds
and inputs. It requests exit on the last return to selection. The script
splits and verifies the resulting session, not equality to the original
standalone matches. Enemy counters persist across the session. Check each
`rematch_ready` for retained storage, and check `replay_uncapped` per round
before interpreting an uncapped test. Never use this mode to estimate FPS.

In local session `49d1d0890640963b`, Suika/Orin, Aunn/Orin, Nazrin/Mamizou,
Ran/Ran and Suika/Orin completed 83,933 matching updates. The second match
ended by timeout. Both seats returned to selection five times. In probe
`5c5f66d4bb8c5c84`, priorities 26 and 40 retained their original arguments;
only priorities 10 and 11 had reconstructed menu objects. Compare against
that process's pre-game menu, not an empty stage-manager list.

## Probe the return to character select

For a completed paired fixture, add `--post-match neutral`, `--post-match confirm`
or `--post-match dialogue` to `replay-trial.py --game ...`. Only the local
recorded adapter continues after match point. The launcher still closes the
room. Inspect both seats' `post_match_poll` events through poll 900. Neutral
sends no input. Confirm tries P1 shot once at 420. Dialogue taps winner shot
every 30 polls from 420 only during the flagged message, then tries one P1
direction at 720 if the menu has returned. Check the actual picks before and
after the direction; a successful replay alone does not imply cursor movement.

Source `f2168e1405593754` (5fa9ddd0-arena, Ran/Ran, cards 9/9), replayed
with `PRISMARINE_ENEMY_ARENA=1 --uncapped --loading-test playable` in the local
runner, matched 5,214 and 5,029 states on both seats. Neutral `1b09dd571a1e3b90`
and single confirm `67fae9f436de88bd` retained the round root through poll 900.
In `bc4b2e9c475961b4`, P2 taps at 420 and 450 during priority-41 script 4
preceded root removal by poll 480 and screen 11 by 570. Menu +34 read 999,
not the startup 19. In `3a62bb5d846a3ae7` P1 up at 720 changed Ran to Marisa
by 750 on both seats without changing P2, cards or readiness. Do not infer
that P2 alone or exactly two taps are required. This is not a second match.

## Replay enemy storage offline

```powershell
python -B scripts/replay-enemy-arena.py PAIRED.zip --role host --capacities 128 384 489 512 --window 1 13910 13922
```

Use a completed instrumented `PRISMARINE_STORAGE_TRACE=1` recording. The playable
trial does not log this tape. No game or network is needed. Separate processes
can analyze different seats or recordings concurrently. The script checks
observed enemy lifetimes with the coverage reader and reproduces the recorded
free list, including every fallback and generation rebind, before changing
capacity. Zero models native-only storage. `peak_unavailable` includes slots
withheld until reset. Detached generations remain in occupied or native counts.

The optional window shows ownership at logged polls (round, first and last
zero-based local index inclusive). Birth, release and rebind counts are
cumulative. Submitted masks are local, not the confirmed delayed input pair.
This holds event order fixed: it does not execute ECL, regenerate allocations
from changed inputs, restore object bytes or predict timing. Verify actual
changes with paired native replay before relying on them.

## Compare a match

From the repository root in PowerShell, substitute the shared ID and log folder.

```powershell
$id = '341ebd1121742dff'
python scripts/verify-versus.py "games/$id-logs-host.zip" "games/$id-logs-guest.zip" --pacing
```

1. Check the build IDs in both session files and the match IDs in the ZIPs.
   Host comes first. For a two-window test with both logs in one ZIP, pass
   that ZIP twice. If no ID was assigned, compare `attempt-*-session.txt`
   on both PCs. There is no gameplay replay yet.
2. Read the first error **above** the final verdict. The verifier checks
   menu history, picks, equipped classes, rules, seed and initial state
   before comparing each round. A setup difference makes later gameplay
   comparisons unreliable.
3. Find the first differing update in that round. Compare the previous
   matching state, the inputs applied on the differing update and the next
   few states. The verifier checks delayed P1/P2 inputs against each
   seat's submissions. If those differ, investigate input delivery or
   delay before studying enemies.
4. Read the end of each `*-match-*.jsonl.gz` inside the ZIP. Look just
   before `network_error` and `replay_end`. A launcher reporting EOF or a
   connection reset may simply have lost its local game after a safety
   check stopped it. A truncated log without a terminal event leaves the
   cause open.

To see the last diagnostic events without unpacking either archive, run
this from the repository root. Change `guest` to `host` for the other seat.

```powershell
@'
import json, runpy, sys
from collections import deque
from pathlib import Path
open_log = runpy.run_path("scripts/verify-versus.py")["open_log"]
with open_log(Path(sys.argv[1]), sys.argv[2]) as stream:
    rows = (json.loads(line) for line in stream if line.endswith("\n"))
    skip = {"network_tick", "network_corrected", "bridge_progress", "victory_input"}
    for row in deque((r for r in rows if r["event"] not in skip), maxlen=8):
        print(json.dumps(row)[:600])
'@ | python - "games/$id-logs-guest.zip" guest
```

**Align by round and confirmed update.** Each `network_start` establishes
a new baseline. The first confirmed update is baseline `frame + 1`.
Flatten `worlds` in emission order, including the knockout record.
A poll can confirm zero or several updates. Poll indices, wall time and
line numbers can differ across peers. C3/C4 cut-ins, including automatic
chain attacks, can hold the native clock while input updates continue.
A native frame in an error may therefore differ from the verifier's frame.

The compact archive keeps inputs, player summaries and a fingerprint of
the recorded world. Use the session's first DESYNC message to identify
the system. For a repeat, set `$env:PRISMARINE_FULL_LOG='1'` on **both** PCs
before starting Prismarine. Mixed detail levels produce different record shapes.
Full logs expose component digests, not every byte of a checkpoint.
`PRISMARINE_STRICT=1` on either player stops at the first confirmed mismatch.
Unset these variables to restore defaults.

`--export new-file.json` writes a matching input prefix with seed, rules
and delay. A partial match can produce a file and still return failure.
The smaller `*-inputs-*.jsonl.gz` lacks world checks. Neither file plays
directly in TH19.

## Read the evidence

| First signal | What to check |
| --- | --- |
| Channel or manifest timeout | Compare both setup stages. A peer may still be opening WebRTC while the other waits for a manifest. A timeout alone says nothing about installation compatibility. |
| `selection_mismatch`, `card_mismatch` or `invalid_card` | Compare final ready picks, loaded player IDs and actual equipped classes. An index can agree while the object differs. Card numbers in the HUD start at 1 and log IDs at 0. |
| `attacks` alone, repeatedly recovering | Compare `trial_display` dimensions. Some attacks store scaled screen coordinates. Reproduce at equal and unequal resolutions and verify the native writes before excluding any field. Recovery alone cannot prove a cosmetic difference. |
| `enemy scripts`, `enemies` or `waves` after a clear | Compare the same seat across peers. Both seats share the wave sequence but can advance at different rates. Check the primary clock and cursor, flags on survivors and the first differing death or reward. See [ECL traces](ecl.md). |
| `unsupported_attack`, `unsupported_bomb`, `unsupported_laser` | Save the side, class RVA, allocation size and triggering move when available. Verify ownership, child allocations and destruction before accepting a new layout. |
| `task_result` at priority 19, code 3 | Inspect `round_control` in a trial replay. Prismarine accepts a cut-in with a device, flag `0x40000` and 1–39 ticks remaining. Other paths to `0x116ab0` include flag `0x10` at `0x116987`, mask `0x60` at `0x116a2b` and the `0x10000` transition with `1 < elapsed < limit` at `0x116a92`. Code 3 alone cannot identify the branch. |
| `task_change` at priority 24, callback `0xba250` | A native screen shake entered the scheduler. Trace the call to `0xb9f00`. Bomb shakes can start well after the bomb object appears. Verify the arguments against [shake.rs](../crates/th19/src/stage/replay/shake.rs). |
| Allocation error during a curved laser clear | Check all three arrays. A split can reduce the point count at `+0x8a8` without shrinking the buffers. Interval capacity at `+0x86c` determines their sizes. The temporary split mask lives only within the clear routine. |
| `unaccounted` | Reconcile the sequence change from `before` to `after` against `births`, `expected` and `last`. `missing` lists surviving unexplained allocations. An empty list can still mean an object was created and freed in one update. |
| `release_mismatch` | Compare removed objects with intercepted frees. A missing free or still-linked object makes reuse unsafe. |
| Failure after KO | Check `confirmed_knockout`, score, winner movement and `round_reset`. If both games logged `match_complete` and successful `replay_end`, investigate final peer agreement separately. |

For example, two laser/segment pairs created and one pair destroyed
produce **six** allocator events but only **two** surviving births. Check
the order and identities of all six. `transient_pairs` means Prismarine
accounted for short-lived allocations. The `pairs` count covers laser
segments with their owners and ECL contexts with their nodes. The
`curves` count covers curved lasers created and destroyed in one update.
Each curve accounts for eight events, including its three arrays.

Priority 27 keeps 128 inline slots. Additional active nodes use separate
200-byte allocations. Check the active list at manager +0x6414 and the
node at allocation +4 when diagnosing a missing overflow allocation.
For Yuuma C2, callback 0 can use 256 records of 56 bytes. The sprite
length and registered array size must both be 14,336 bytes for this layout.

## Committing late inputs to a live match

Prismarine predicts missing inputs and keeps recent native checkpoints. When
an input changes, it restores the checkpoint before that update, runs
TH19's update tasks again without intermediate draws and adopts the
corrected history. A later packet can rewind that same interval again.
A remote player can visibly jump on the next draw.

During resimulation, Windows keeps a cumulative set of written pages
for the projectile and sprite pools. Each checkpoint compares that set
against its immediate predecessor. A page can change and then revert
before the last tick. Reset the watch at the end of the correction and
rebase it after every restore. A shared page list keeps all its pages
alive, even when an individual page has only one reference.

For timing comparisons, group `network_corrected` events by the length
of `applied`. Divide `stage_us` and `tick_us` by that length for checkpoint
and simulation cost per replayed tick. `validated_us` is cumulative from
capture start. Adding it to those timings double counts the replay.
Check `network_tick.interval_us` separately for player-visible stalls.

The game can unlink an object while an older checkpoint still needs its
storage. Prismarine defers verified releases until those checkpoints expire.
Objects unique to a discarded prediction must stay separate from the
corrected lists. This is why a new object type can stop rollback even
when both players see identical gameplay. Matching hashes only cover the
fields Prismarine compares.

## Two independent games

For the packaged trial, run `prismarine-versus.exe --room-test "SECOND_GAME_FOLDER"`
with two clean installs. This exercises real room setup and simulated
input latency. Use `--match-test` for automated round transitions on one
installation. These tests launch and close TH19.

For an independent on-time comparison, close Steam TH19 and run the
offline lab from the repository root with the pinned loader.

```powershell
$loader = 'target/juno-ref/target/i686-pc-windows-msvc/release/d3d9.dll'
./scripts/run-lab.ps1 -Loader $loader -Mode pair -SinglePass -WithReference
```

Two peers can share the same bug. The reference runs the inputs without
late corrections. Preserve the seed, picks, rules and starting frame when
reproducing a failure. The trial starts at native frame 90 and older
offline tapes at 420. A CPU roster survey identifies layouts only.

To rerun both sides of a trial, use a standalone v1.10c folder in
windowed mode and the same pinned loader as the packaging script.

```powershell
python scripts/replay-trial.py HOST.zip GUEST.zip --game 'udoalg v1.10c'
```

Omit `--game` to inspect the pair without launching. The developer
adapter uses zero additional delay, replays the recorded winner movement
and adds two neutral seconds after an interrupted input stream. The
last few submissions can be present on both PCs without having been
confirmed. The script labels this extension separately. The local ZIP
contains both roles. Comparing those roles checks agreement between the
reruns. Compare the original prefix separately to detect shared errors.

For an archived match, use each round's `network_start.seed` and the
confirmed `worlds[].inputs` in frame order. These pairs already include
delay. Feed them at zero additional delay, keep the victory masks and
stop at the last shared confirmation. Reusing `submitted` with different
delay, generating fresh round seeds or switching to bots can produce a
different match even when both rerun peers agree.

Run `python scripts/compare-recording.py SOURCE.zip RERUN.zip` to compare
the host's recorded inputs and hashes against a rerun. Use `--role guest`
for guest logs. Use the shorter recording when the original crashed
between confirmations. The script reports extra neutral updates that
drain the network queue separately from the recorded prefix.
Trial protocol 10 adds `worlds[].ecl`. Live comparisons include it in
the full digest. Compact logs keep it separate so a pre-v10 source can
still be compared on the original fields. A new source requires the
script check on the rerun too.

For stock timeouts, look for `confirmed_timeout` at the end of the
finalized worlds, not just `network_complete`. The last world must show
native frame 18000, an expired clock, both players alive and one native
win awarded to the indicated side. Draws are unsupported. Check the 60
victory inputs and the next round or `match_complete` separately.

Protocol 11 checks both enemy ID counters live. At a confirmed result,
the native dispatcher can be several predictions ahead. Enemy spawns
during the victory sequence can advance the counters differently on
each PC. Compare `round_seed.prior_enemy_ids` with `round_seed.enemy_ids`.
Only the latter come from the confirmed result. Prismarine restores them after
teardown and before either new enemy manager allocates IDs. Older
recordings may therefore differ in their next round's actor hashes.
Check the IDs, the script digest and positions before blaming the RNG.

If only the second RNG pair differs on the initial comparison, check the
[setup worker trace](native-rollback.md#the-wave-order-loop) against the
wave table digest. Local trial replays log `round_trace` during rematches.
Group these events by handoff and dispatcher update, since multiple
updates can run while the native frame stays at zero.
Run `scripts/verify-versus.py` with `--pacing` to see the second RNG
at each change through frame 90. For a combined local archive, pass
the same zip as both host and guest. Offsets count forward from the
handoff seed assuming uninterrupted draws. The inferred copy subtracts
256 wave-order draws from the final local offset. A question mark
means the pair disagrees or the model found no match within 1024 steps.
This diagnostic leaves the normal state comparison unchanged.
When the report shows `ANM slot 2 17+84 -> 16`, compare the number of
calls on both peers. The [loading animation](native-rollback.md#the-loading-animation)
uses ten draws per launch. The local replay probe logs `anm_child_rng`
for opcode 501 on dispatcher ticks 0–15 when either generator changes.

## Laser and scope collisions

For trial matches, [scope.rs](../crates/th19/src/native/lab/scope.rs)
observes the edges TH19 sends to the segment test at `0xd203a`. The
polygon may alternate two radii, and a hit may end the loop early.
Reuse a complete list only for bit-identical geometry and FP control
settings. Each new segment still goes through TH19's intersection test.
The cache contains no object pointers or collision answers and can be
discarded at any point, including across a rewind.

For a local audit, build the i686 adapter with `--features scope-audit`
in place of `offline-lab` and use it as `th19_prismarine.dll` in a separate
test directory. Set `PRISMARINE_FULL_LOG=1` for the launcher. The audit
compares synthetic cases against the unmodified routine at startup and
rechecks every cache hit during play. `scope_verified` logs powers of two,
so the final count is a lower bound. `scope_mismatch` stops the test.
The extra native calls make this build unsuitable for timing gameplay.

For stutter, compare `--pacing` intervals after 4+ frame rewinds against
intervals without rewinds. A 60 Hz update has about 16.67 ms. The measured
interval belongs to the preceding poll and includes waiting. It cannot
by itself isolate rendering cost or prove a network stall.

## Standalone restore probe

`prismarine-check stage` rewinds private copies. The separate
`prismarine-check stage-probe GAME_FOLDER Stock PRISMARINE_TH19.dll STAGE_PARENT`
uses a staged standalone v1.10c installation with thcrap and temporarily
changes live memory. Use a disposable offline match. Verification failure
can terminate the game. Restoring the original bytes alone does not
establish deterministic resimulation. The standalone launch path remains
unverified.
