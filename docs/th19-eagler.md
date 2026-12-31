# TH19 web beta versus native rollback

Source review of [Eagler Touhou `96fcf307`](https://github.com/Ritosa2333/eagler-touhou/tree/96fcf307edba637b14b18e02da48546fed1dda15/ports/th19). Paths below are relative to `ports/th19`. This compares the checked-in runtime, not a measured browser build or a particular room's launcher settings. No cross-engine fidelity or performance equivalence is assumed.

## What runs on a correction

- `web/sdl-runtime/netplay.mjs:47–59,270–324` enables rollback unless mode 1 is requested. Configured delay defaults to zero and accepts 0–8. The live prediction window is eight, like Prismarine. The 8 ms pump accrues separate 60 Hz input and simulation budgets on the same event loop. At 50 ms RTT and zero delay the queue ceiling is four ticks ahead of simulation, **not** four frames of mandatory delay. It can keep sending during a confirmation stall, but not while synchronous simulation blocks the event loop. It budgets up to three simulation advances, avoiding some intermediate draws.
- `web/sdl-runtime/rollback-session.mjs:4–91` predicts held controls except bomb, pause and touch displacement. After three recent short directional runs it can predict a release **after** three ticks of a new direction (zero-based start + 3). Receipts accumulate until reconciliation. The earliest mismatching prediction starts the repair; the predictor can also invalidate the remaining unconfirmed suffix. It saves pre-step state only for speculative frames, including frames with an exact remote mask beyond a hole. A corrected step with contiguous known inputs needs no new save. This does not mean one save per rewind.
- `web/sdl-runtime/native-adapter.mjs` suppresses presentation during resimulation, buffers sound commands for confirmation and requests a selected-state hash every 120 steps. `web/cpp/sdl/Application.cpp:6134–6164,6210–6264` restricts speculation around transitions, runs the ordinary local game tick with injected controls and gates drawing. Animation clocks still advance. The hash covers selected player, rule, projectile and enemy fields, not the entire checkpoint. A less frequent check is not evidence that fewer objects need restoring.
- `web/cpp/game/WorldCheckpoint.hpp` copies two typed worlds and root ECL VMs, rebinds VM references and saves both shared animation RNG streams. `web/cpp/sdl/ApplicationCheckpoint.inc` also retains mutable HUD, effect and animation state. Immutable resources remain external; generation checks protect restore. Up to 16 outstanding handles and eight released snapshots for reuse do not imply allocation-free copying. This is a C++/WASM game implementation, not a snapshot of `th19.exe` or WASM linear memory.
- `tests/pressure-browser-smoke.mjs` tests memory growth and save/load/re-step hashes. It saves periodically and presents only the last step in a 200-tick loop. It is not a 60 Hz multiplayer comparison. The reported cosmetic differences cannot be attributed to a specific optimization from these sources alone.

## How often could a speculative-only policy matter?

Original `08400fd4-arena`, session `155eac2013d2c5f2`, delay 0. Both matches verified host first with `scripts/verify-versus.py --pacing`. Use complete launcher windows only. These are counts for Prismarine's observed schedule, not predictions of the beta's schedule.

| Match | Seat | Advances | Prior backlog sum | Launcher outstanding sum | Both inputs known at dispatch | Interior confirmed / replay ticks |
|---|---|---:|---:|---:|---:|---:|
| `06d91479b66a00d8` Reimu/Marisa | Host | 19440 | 42363 | 59930 | 1873 (9.63%) | 224 / 9580 |
| | Guest | 19440 | 7979 | 12176 | 15243 (78.41%) | 74 / 1865 |
| `5c62660c7cff9ba9` Mamizou/Zanmu | Host | 13920 | 26855 | 40194 | 581 (4.17%) | 295 / 7043 |
| | Guest | 13920 | 2880 | 6647 | 10153 (72.94%) | 82 / 900 |

Reproduction: select `session.txt` lines by `trial_log.match` ordinal (1 and 2 respectively), restarting the frame count each round. At regular zero-based poll `n`, `b = n - cumulative worlds through that poll` counts prior unconfirmed updates. The launcher includes the proposed update: `u = n + 1 - decision.confirmed` (`src/trial.rs:684–698`). Thus `b = max(u - 1, 0)`. In each complete block the number with `u = 0` is **60 + sum(b) − logged unconfirmed**. This recovers counts, not individual timestamps. Check the frame endpoint, the sum of seat depths against `corrected`, and that the count lies between zero and the number of polls with `b = 0`. All 324 and 232 windows per seat respectively passed. Exclude result polls and partial tails.

For replay depth `d`, `max(0, d - b - 1)` counts intermediate post-step states strictly before the confirmed boundary. Keep the final state and the boundary before any remaining speculation. This measures only one possible opportunity, not safe deletions. `crates/th19/src/stage/replay/network.rs:1378–1518` consumes checkpoints for confirmed worlds, input preflight and results; `late.rs` recaptures and `retire.rs::adopt` checks adjacent lifetimes. Even a frame never rewound can contain a short-lived native allocation. A compact confirmed path would need equivalent hashes, result handling, ownership and a valid base for the next prediction.

## Earlier proposed test

The guest spent 48 complete Mamizou/Zanmu windows with every input known; the host had none. Reducing guest work could indirectly lower host prediction depth if guest dispatch is limiting progress. It cannot be assumed to recover the entire checkpoint time. First measure consecutive fully known updates and checkpoint/forward costs on a newer paired build with seats reversed. Separately model bounded input production during a stalled simulation versus today's one submission per native dispatch. Count queued-input age, peak depth, replayed ticks and throughput; do not invent additional device samples or report a queue as free responsiveness. Retain native per-world verification. The [directional prediction comparison](rollback-labs.md#directional-microtap-comparison) isolates this rule from bomb suppression and scheduling.

## Field check: dc1963ef-arena

Rechecked the beta at [`8d2ee599`](https://github.com/Ritosa2333/eagler-touhou/tree/8d2ee599/ports/th19): same `ports/th19` tree (`ddc16dee`) as above. There is **no matched benchmark of the two engines**. Compare the work they schedule, not reported browser FPS to native simulation Hz.

### Source and stop events

`games/arena1-anti-stall-experiment`, original host ZIP first, `scripts/verify-versus.py --pacing`. For `9ebe0d9b973de38a` run `scripts/split-session.py HOST GUEST NEW_DIRECTORY` and verify each pair separately: the unsplit verifier stops at the rematch selection. All four seats used Balanced, no synthetic stall, auto delay 0, startup RTT 100.411 or 101.310 ms. Card numbers below are one-based. The shared prefixes are **56,280** matching finalized worlds and delayed input pairs, not three completed matches.

| Match | Picks | Shared updates by round | Outcome |
|---|---|---:|---|
| `9ebe…` M1 `8292957bc50250e4` | Seiran 10 / Zanmu 10 | 8059, 5070 | 0–2, returned to selection |
| `9ebe…` M2 `f214f011cb815c79` | Yuuma 10 / Reimu 5 | 9700, 14192 | R2 both stopped, native frame 10657 |
| `b697f1fa8e79a998` | Marisa 10 / Sanae 3 | 8301, 6840, 4118 | R3 guest stopped, native frame 3549; host then lost peer |

No first differing confirmed state or input. These are allocator guard failures, not evidence of a native access violation, exhausted arena or a transport-initiated disconnect. Native frame numbers can lag input updates during cut-ins.

- Yuuma: 11 events, seven survivors. Context/node `173410/11` on host and `188164/65` on guest died before capture. New contexts `173414` and `188168` reused their addresses; only the guest also reused the node. The old six-event special case rejected a valid replacement when unrelated objects also spawned.
- Marisa: 42 events, 38 survivors. Guest laser `125518` and segment `125519` disappeared; segment `125525` occupied the same address. A vacancy check depended on local heap reuse. The host accepted a transient pair at that frame.
- The old logs alone do not prove the destructors. In `stage/replay/spawns.rs` verify the old laser's `+0x868` link and count 1 at `+0x86c` before the child free (v1.10c RVA `0x162b4`). Require child then owner releases. ECL requires context then still-linked node releases (`0x16b571/0x16b5e7` or `0xf327/0xf357`). Require the captured replacement's kind, generation, allocator family, length and survivor serial, including the replacement ECL node link. Account for every event exactly once. Never retain the dead generation. This does not generalize to arbitrary same-size reuse.

Native checks on `dc1963e` plus the fix, `target/phase1-clean-13922`:

- `PRISMARINE_ENEMY_ARENA=1 python -B scripts/replay-trial.py HOST GUEST --game target/phase1-clean-13922 --uncapped --loading-test playable` → `957af7d517f7efaf` exercised segment reuse and overlapping rewinds at 3549. Repeat `7ea90346edb0753a` had no reuse there. Both reached 4252 R3 updates, including 130 neutral updates beyond the host recording. The control without `playable` (`eccc05b629d544bb`) agreed locally but differed from source at R2 initial enemy counters, RNG and wave state. Do not count that control.
- `python -B scripts/replay-session.py HOST1 GUEST1 HOST2 GUEST2 --game target/phase1-clean-13922 --uncapped` → `b7d3844581731c83` preserved prior enemy counters. Both logged `reused_pairs: 1` at 10657; host corrected across it. Both reached 14327 matching R2 updates. The splitter rejects `invalid successful replay_end` because the interrupted tape drained successfully without a match winner. Do not mark it complete. Independently compare the four raw rounds in order with `scripts/compare-recording.py`'s `read` and `check_world`: check setup and initial world, every available source input, world and ECL digest, victory samples, then both local peers through their shorter length. Both reproductions matched each seat's source prefix. The last Yuuma input `[11,43]` came from paired submissions, not a confirmed source world. No source oracle exists beyond the recordings.

### Where 60 Hz was lost

Use `network_tick` poll i and the next tick's interval and forward time; exclude i=0 (startup) and unmatched final polls. Both seats, seven rounds: 112,573 intervals, 51.98 Hz pooled. Of 1,870 complete launcher windows, 1,396 were below 58 Hz. The first 600 intervals after startup per seat/round averaged 59.77 Hz, but drops appeared well before the worst pressure.

- **Quiet example:** join the verified full replay worlds to the compact field data by match, round and update, not by native frame. Yuuma R1 updates 3001–3060 averaged 38 bullets and 21 enemies across both sides, no held clocks. Host/guest ran at 50.5/48.6 Hz. Guest replayed 58 ticks in 14 passes. All 14 intervals over 25 ms followed rewinds. Live saves and recaptures averaged 3.45 + 3.09 ms per poll versus 1.98 ms forward. The guest logged 58.5 ms total pacing, no input wait. Entity counts omit effects and other work. Across non-held updates with ≤50 bullets and ≤30 enemies the pooled rates were **59.30/59.37 Hz**, versus **45.08/45.23** with ≥300 bullets. A quiet dip is real, not universal.
- **Guest:** 5,902 of 6,387 intervals above 25 ms followed a rewind. For 5,341 of those 5,902, live capture + restore + recapture + simulated ticks + forward alone exceeded 16.67 ms, excluding bridge and drawing. Across all seats a four-tick rewind had median observer time 22.32 ms; five ticks 30.82 ms. Recapture averaged 2.58 ms per corrected tick versus 1.09 ms simulating it. These are elapsed times, not CPU samples.
- **Host:** 3,217 of 6,748 long intervals had **no** rewind. Of those, 2,845 were in complete launcher windows with neither pacing nor prediction waits. Median residual after observer and forward on the 3,217 was 21.59 ms. In Yuuma R2 updates 12856–12915, 39 of 60 finalized updates held the native clock; host averaged 39.39 ms, of which 21.24 ms was residual. Draw, presentation, logging and OS scheduling are not separable in this build. Do not charge all of that time to the GPU or GGRS.
- **Pacing:** Marisa had no prediction waits on either seat. Guest logged 44.97 seconds of holds across 239/320 windows, host 0.40 s across 9. In `9ebe…` guest/host logged 57.95/2.15 s of holds, 2.67/2.00 s of waits. Median RTT 100 ms; no reported local queue drops/send errors. This does not exclude wire jitter. A one-frame estimated lead plus ordinary in-flight inputs can satisfy `should_trim_lead`; the extra 6 ms is a spacing adjustment, not a maximum hold. Holds can overlap slack the game would otherwise spend waiting. These observations neither prove a recurring peer feedback loop nor show that disabling pacing would recover those seconds.

### Which ideas transfer?

1. `stage/replay.rs` captures **before** `network_update` submits input. `network.rs` preflights, `late.rs` restores, verifies, replays without drawing and recaptures every corrected state. This build already uses single-pass network corrections. The address-based ownership checks compensate for not owning TH19's object graph. Eagler owns its typed game state. The useful target is cheaper per-tick state retention, not copying a process heap, removing validation or changing networking libraries.
2. Using the complete-window calculation above, only **6,425/112,200** dispatches had both inputs known. Skipping only on-time saves would leave 94.3% of dispatches speculative here. This count is not a percentage of bytes or time and does not include corrected interiors.
3. On Seiran, `compare-microtap.py` counted 13,028 ticks in regular multi-tick rewinds with repeat-last vs 13,177 with the reference direction rule. The CLI rejects interrupted matches. For those use the `Round` model only after verifying each shared prefix; retain whole regular batches at indices below the minimum of the shared length and both poll counts, omit terminal batches and require zero control misses. Marisa: 18,590 → 18,772; Yuuma: 25,681 → 25,961. This changes directions only, on fixed schedules, not the beta's full predictor. No evidence to replace repeat-last here.

### Capped local control

`PRISMARINE_ENEMY_ARENA=1 PRISMARINE_REPLAY_PROFILE_CHECKPOINTS=1 python -B scripts/replay-trial.py HOST GUEST --game target/phase1-clean-13922 --profile --prefix 4200 --latency-ms 50 --input-delay 0 --scheduler balanced` on Marisa/Sanae. Change flags per row (`--latency-ms 35 --guest-latency-ms 65` for asymmetric). All matched original inputs, worlds and ECL on both seats. Per run pool both seats, work at polls 0–4199, intervals 1–4200, first 35 profile windows per seat, no tail. Last two runs include new draw/bridge timers.

| Policy, added ms, delay | Replay IDs | Replayed ticks | Intervals >25 ms | Hz |
|---|---|---:|---:|---:|
| Original Internet, auto 0 | `b697…` | 4310 | 357 | 57.81 |
| Legacy 50:50, 0 | `5eb05dddf745df58` | 4443 | 44 | 59.89 |
| Balanced 50:50, 0 | `5d983db5eb5b0995`, `039c85fbec47631f` | 4401 / 4411 | 60 / 62 | 59.94 / 59.88 |
| Balanced 50:50, 1 | `3f23d9171d3a2179`, `a28e7b81899747a8` | 3166 / 3202 | 9 / 14 | 59.97 / 59.99 |
| Balanced 35:65, 0 | `b115c0542a5cbd8a` | 4394 | 55 | 59.96 |
| Balanced 35:65, 1 | `f5044c127e476cdd` | 3343 | 19 | 59.94 |

Balanced 50:50 tested in both orders: delay 1 reduced work 27.7% and long intervals 81.1%, not correction frequency (2534 → 2542 passes). Cost: one local frame. The local setup never reproduced the field slowdown despite comparable replay counts. Do not extrapolate that percentage to the Internet. In `5d983db5eb5b0995`, live + corrected saves cost 2.31 ms/poll, including 1.13 ms animations (0.78 ms sprite blocks), 0.88 ms core and 0.019 ms ECL. Forward allocation/free hooks together cost ~0.005 ms/poll. This argues for treating the arena as a reliability tool, not the primary speed fix.

Next: same PCs and picks, manual delay 0/1 in reversed order with the new draw/bridge split, then swap seats. Separate clock-held draws from simulation overruns. Test a lead deadband against the existing stall recovery control, and profile a checkpoint prototype that retains exact changed sprite/core data without rebuilding unchanged regions per replay tick. Require overlapping corrections and source hashes before adoption. No change to live pacing, prediction or automatic delay from this experiment.
