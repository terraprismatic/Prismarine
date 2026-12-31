# Rollback experiments and native probes

For a multiplayer failure, start with [paired-log triage](rollback.md#offline-triage).
For checkpoint changes, use [native replay batches](rollback.md#native-replay-batches)
and [paced profiling](rollback.md#profile-a-paced-recording). The offline input
experiments below model prediction and scheduling, not native checkpoint cost.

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
