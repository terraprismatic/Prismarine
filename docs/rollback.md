# Diagnosing TH19 rollback

Start with the two original [private trial](private-trial.md) ZIPs. The first
confirmed difference and the event that stopped the game can have separate
causes. Record both, including the round.

- [Split consecutive matches](#multi-match-sessions)
- [Replay recorded inputs](#native-replay-batches) and [profile checkpoint costs](#profile-a-paced-recording)
- [Compare a match against the original](#compare-a-match)
- [Offline prediction, pacing experiments and native probes](rollback-labs.md)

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
- Newer trials also time the connected launcher's `advance` round trip as
  `bridge_us` **inside** the current observer (including holds, input waits
  and IPC). This is not Internet RTT. The **next** tick's `previous_draw_us`
  totals native draw calls on the game thread after the previous forward
  step. Subtract it from the residual, not the observer. This is not GPU
  execution time. The remaining interval can include presentation outside
  those calls, frame limiting, logging and scheduling. Legacy archives have
  neither of these fields.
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
`reused_pairs` is a subset of `pairs`: an old pair died and a captured
successor reused storage in the same update. For `dc1963ef-arena` see the
[allocation and pacing investigation](th19-eagler.md#field-check-dc1963ef-arena).
An empty `missing` list alone does **not** prove release order or ownership.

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
