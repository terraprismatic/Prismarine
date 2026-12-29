# TH19 rollback: cross-build and patch review

Static review of Prismarine `cdd44e8` on `main`. **Keep the stock adapter strict.**
The largest confirmed integration issue is not a collision with SuperChrim's own
writes. A dependency replaces both animation callbacks and gives previously
captured list memory a new meaning, including a reallocatable draw buffer.
Do not enable a patched profile merely by accepting two new callback addresses.

Addresses are hexadecimal RVAs (image base `400000`), `+` denotes object offsets.
Priorities, script ordinals and instruction numbers are decimal. References to
native code below are v1.10c unless specified. Static paths are not evidence of
execution in a human match. No patched game was run for this review.

## 1. What the community databases corroborate

| Local Ghidra program | Version evidence | Executable SHA-256 |
|---|---|---|
| `th19.exe` | `1.00a` string at `17E0D4`, old ANM lookup | `70bd0434cd6e6c56a43844b26b59682acd45234f0e0d3ff17f56e4b3f059430d` |
| `th19.v1.10c.exe` | `1.10c` at `1A05E4`, matches the standalone replay EXE | `8918fb39d511c9906ef769c6dd2761e7cb44ded5b7c4c1cd99c8992d12c078e9` |

Used Ghidra 12.2 headless `-process -readOnly -noanalysis` on the private
`ghidra-local/TH19.gpr` copy. No label transfer, checkout or reanalysis. Keep
archives, extracted symbols, instructions and reference tables out of Git.
The older program logs a `BadDataType` access error. Some fields in the newer
one are also placeholders. Prefer a constructor, reader and teardown over a
carried-forward type. The following is an index-wide comparison plus targeted
instruction traces, not a manual review of every routine.

* `getFunctions(true)` yielded 7,789 / 7,786 internal functions, of which
  3,527 / 580 have user-defined symbols. These are not total symbol counts.
* Of 233 same-name composites under `/zTh19…`, 203 have the same byte size.
  Sixteen changed to one-byte definitions. Even equal size is weak evidence:
  check field offsets and which object the instruction actually receives.
* Conservative matching: require at least 32 bytes, eight instructions, decoded
  lengths adding to the function body size, and a unique sequence of
  `(offset from entry, instruction bytes)` in both builds. Of 3,947 / 3,934
  eligible functions, 289 pairs matched, none at the same RVA. In 87 the old
  symbol is user-defined and the new one default. This misses moved references
  and includes library code. Matching bytes alone do not identify callees.
  Useful old → new anchors: ECL initialization `E2E0 → F220`, recursive VM
  removal `BF160 → CCAF0`, tree deletion marking `BDF50 → CB710`, child lookup
  `BD8E0 → CB0A0`, temporary ECL stack read `151A40 → 16BC50`.

### Dispatch contract

Cross-checked [MANAGERS](../crates/th19/src/stage.rs), [EXTRA and ORDER](../crates/th19/src/stage/replay.rs)
and [layout](../crates/th19/src/layout.rs) against the stock instruction index.
For each expected callback, find `PUSH image_base + callback` followed in the
same function's next 16 instructions by `CALL D5A60`, `PUSH priority`, then
`CALL D5C70`, in that order. **All 21 callback/priority pairs** have witnesses
(31 sites, including alternate setup paths). One witness per pair below.
This does not establish the runtime order, flags, multiplicity, owner identity
or size. The 34-entry live schedule still checks those separately.

| Priority | Callback | Push site | Prismarine length | Owner / strongest identification |
|---:|---:|---:|---:|---|
| 14 | CC980 | D13D3 | 8200F88 | ANM UI, same manager as 42 |
| 15 | 13A1C0 | 13A7B4 | 408 | PauseMenu, called `match_task` by the observer |
| 19 | 116400 | 118694 | 180 | Round controller; not the old 170-byte GameThread |
| 21 | 150130 | 150DE5 | 2E4 | ReplayManager |
| 22 | EC1D0 | ED2E9 | 3638 | Stage; optional shake wrapper is separate |
| 25 | 152A20 | 1532A2 | 1078 | PopupManager |
| 26 | DD6B0 | DDBA4 | 1008 | AbilityManager, previously 1018 |
| 27 | 11FA20 | 11FFB8 | 6484 | HitboxManager, including inline damage |
| 28 | 146070 | 147BCA | 14C48 | Player, including inline player shots |
| 29 | 10DE30 | 10E2A6 | 1FC | EX manager, not the derived controller |
| 30 | E7860 | E881F | D0 | GaugeManager |
| 32 | EDAB0 | EDBEB | 40 | BombManager, not the active bomb |
| 34 | 11AEF0 | 11D3C2 | CC | Ghost/world task; old GhostManager and timer behavior |
| 35 | 10B120 | 10BCEB | 4C88 | EnemyManager |
| 36 | 1305E0 | 1188EA | 68 | LaserManager, not its dynamic children |
| 37 | F4950 | F6505 | 815728 | BulletManager |
| 38 | 120B30 | 121801 | FF908 | ItemManager |
| 39 | F6C40 | F7363 | C8 | Spellcard |
| 40 | 105CF0 | 106229 | 9040 | Effect manager; old F4500 used side +9048, now +9038 |
| 41 | 112A00 | 114EDA | 530 | GUI including inline lifebars |
| 42 | CCA30 | D13B0 | 8200F88 | ANM world, conditional on round flags |

`D7000` and `D71A0` are the update and draw dispatchers. Priority 15 is not
the round clock. Priority 34's `11AF00` advances a timer read by `11AFE0`;
[replay](../crates/th19/src/stage/replay.rs) explicitly advances it when
skipping draws. Don't remove this when benchmarking a renderer change.

### Animation identity, timing and snapshot boundaries

* The old manager really does use `+764` (`BE18D`), lists `+724/+744`,
  side `+720` and a 15-bit lookup (`BE103`). The [C++ experiment's comments][cpp]
  are not v1.10c layout definitions. The new constructor at `D1000–D1031`
  uses `+754`, 65,536 slots, stride `64C`, free head `+64C076C`.
  The newer database still describes `AnmID_bits` as 15/17. **The instructions
  override this:** `CB8C1` zero-extends AX and `CB8C4` tests `FFFF` for slow
  lookup. `CB92A–CB949` checks alive (`+644`) and the full ID (`+4D8`).
  `CBDDE–CBDE8` combines the slot with the serial shifted 16 bits. `+8200F7C`
  is saved separately. A pool index alone cannot identify a restored VM.
* `CAD66–CAD74` takes the index from `+648` and marks the slot live.
  `CAE41` also assigns `FFFF` on a separate allocation path. Do not classify
  ownership solely from this value. The stock release at `CBCE7–CBCFA` tests
  the address against the pool. [Prismarine](../crates/th19/src/stage/replay/animations.rs)
  accepts checked in-pool links only. Reaching an external VM on those lists
  would need separate lifetime support, not a larger scan ceiling.
* The constructor registers **world first, UI second**; updates run in the
  opposite order. `CC980 → CCCC0` reads `+8` from each list base (`+71C/+73C`);
  `CCA30 → CCE00` reads `+0` (`+714/+734`). The latter skips when both
  `(flags & 5) != 0` and `(flags & 2) != 0`. Both can call `BD660`, recursively
  remove via `CCAF0`, then drain via `CBBD0`. One saved owner is correct;
  the two callbacks are not interchangeable.
* `AnmVMController` starts at `+4D8`. The update node (`+50C`), draw node
  (`+51C`), child node/head (`+52C/+53C`), destruction node (`+54C`),
  effect pointer/size (`+570/+574`), state (`+578`), tick/draw/destruction
  indexes (`+5F8/+5FC/+600`) and free link (`+634`) have distinct roles.
  Stock `CC65B` rebuilds the draw link. `render_word` classifies selected
  **differences**, not bytes that can be omitted from a checkpoint.
* In particular VM `+614..+61F` is position, not unconditionally disposable.
  `BD9A8–BD9F1` adds three globals when `+4C5` is set. ANM 306 sets this byte;
  five stock sites are in `effect.anm`. ANM 422 (`C06A7`) transfers the position
  into `+30..+3B` and clears the source, but no 422 site was found in the 124
  stock files or three replacement ANMs. No gameplay divergence is established.

**Selector probe.** The saved list block starts at `+714`, excluding manager
`+710`. Player (`14633F`), EX (`10DF54`) and effect (`105D0E`) code set the
selector, but priority 14 can run before them. `BD660 → BEFBC → D09B0`
(ANM 504) tests parent `+4CF` then manager `+710` at `D0A22–D0A36`, and can set
child `+4CF` at `D0A7A` before running it at `D0AC5`. `D0770` is different:
it also copies the parent side at `D0880–D0886` on one path. Don't infer a
wrong side from a read alone. ANM 508 selects `GameSide+28` using `+4CF`
(`BEFDC–BEFE9`) and calls `106940`. None of the 49 stock 508 sites has an
incoming literal launch in its file. This rules out a simple literal 504 → 508
chain there, not all side effects. First log `+710` at capture, after restore
and at the first child creation **before a selector write**. Compare script,
side, full ID and list membership against a forward control. Only extend the
snapshot if a live read depends on the old value. See the [updated ANM census](native-rollback.md#other-animation-consumers).

### Other ownership checks

| Area | Consequence for rollback |
|---|---|
| RNG | The old eight-byte generator is not the new `18`-byte layout. Prismarine's A/B convention names the objects at `1C6620/1C6638`; the database calls the second D. `25FB–2601` updates `+4/+14` and divides by `+10`. The four saved words match; the ranges are not saved. Direct initializations observed set `FFFF00`. Assert the ranges in a diagnostic run before assuming a missing seed. Round `+168..+17F` is a separate copy inside the saved `180` bytes. Trace the worker copy and ANM call order, not just the final seed. |
| Enemy and ECL | `68E4` covers the embedded VM, not every context. Enemy `+10` is the main context, `+1218` aliases shared manager state, `+121C` anchors the parallel list. `168311/16833B` allocate `1208` and `10` separately. [Capture](../crates/th19/src/stage/replay/ecl.rs) checks the back-link at `+1018`. `EnemyData` starts at `+1230`: its `+516C/+5170` flags are enemy `+639C/+63A0`. `FDADC` tests bit 28 of the latter. The separate script digest uses the right base. |
| Shots and damage | The player has 256 inline `128`-byte shots at `+22F8`; priority 27 has 128 inline `C8`-byte damage records. Its heap node starts at `+4`, not the apparent `+0` of the composite list wrapper. `11EBBB` damage overflow is not `14F20E` shot overflow. Check shot birth/free (`14F114`), seat, generation and damage `+94` before calling this covered. A state-2 shot can retain a stale damage ID. The compact bullet digest is not a count of player shots. [Prior evidence](native-rollback.md#player-shots-can-outlive-a-snapshot) did not show stock shot overflow. |
| EX and items | `1051C2` selects the receiving side's `+38` manager. Follow its `+18` controller and `+64` list with child node `+128`, not enemy count. Priority 38 owns 316 inline `CF0` items from `+18`; it does not own dynamic lasers. The old `item_funcs.js` is not a v1.10c map: compare old `124240` to new bomb-fragment logic `137B90`, with stocks/fragments/cap now `+68/+6C/+74`. |
| GUI | `1D1A50` is a pointer slot. The pointed-to `530` bytes are already captured as priority 41 in rollback, including three `54`-byte lifebars at `+31C`. `+310` is instead a pointer to a separate `200`-byte message VM. `102EE5–102F05` can test its state; `112A6A` can free it. The [known live occurrence](native-rollback.md#priority-41-has-a-concrete-child-to-classify) was 320 frames after the award. Keep the confirmed-result boundary. Investigate only if active inside a retained window. |

## 2. zero318: distinguish the experiment from the deployed patch

The [UDoaLG directory][experiments] contains alternative implementations,
stand-ins, notes and game edits. `udoalg_test.cpp` includes multiple render
strategies, a packed CPU collision experiment and math experiments. Neither
those nor [the assembly sketch][asm] are the activation list. Resolve
[global.js][global], [th19.js][common] and [th19.v1.10c.js][version] together.
The shared VM reset replacement is disabled despite a version-specific address.

* **Draw:** `preprocess_layers` walks world and UI lists under the mutex,
  filters VM state, remaps layer numbers and builds padded layer-byte and
  pointer arrays. The main algorithmic change is avoiding repeated linked-list
  traversal per layer. SSE2 tests 16 tags (`PCMPEQB/PMOVMSKB`); AVX2 tests
  32 (`VPCMPEQB/VPMOVMSKB`). Matches still call scalar prep/draw (`CC030`,
  `C50F0`). This is not vectorized VM simulation, a GPU batch or a worker
  thread. Verify stable draw order, layer changes and deletion between
  preprocessing and use. The patch selects a path and buffer alignment at
  load time. Record the actual path on each seat, not just the JS hash.
* **Update:** `D13B1` is the immediate at `D13B0` (world/42); `D13D4` is
  the immediate at `D13D3` (UI/14). The replacement names are correct.
  Both addresses become external callbacks. [read_schedule](../crates/th19/src/stage/replay.rs)
  requires `base + CCA30` and `base + CC980`. If installed as declared, the
  result is `unrecognized callback or allocation`, even if both peers match.
  The scalar replacement still calls `BD660`, processes children, destruction
  callbacks and frees. Compare return semantics (stock tests nonzero, patch
  compares with one), order and reuse. Stock clears `+55C/+560` on each walk;
  do not assume identical write traffic. A store can dirty an unchanged page.
* **Draw allocation:** `D0F9D` initializes the new cache. Relative to manager,
  `+724/+744` count entries; `+728` is capacity; `+72C` owns the aligned
  allocation. `+730/+74C/+750` are derived pointers. The prepass rounds counts
  to 16 or 32, budgets five bytes per padded entry and can call
  `th_aligned_realloc`; cleanup frees the base. **All these fields are inside
  the saved `[+714,+754)` block.** Restoring that block across a moving realloc
  could reinstall obsolete pointers. Even without movement, counts and older
  buffer contents can disagree. Preserve simulation list ends and membership
  counts, keep current renderer allocation ownership, and prove a full rebuild
  before use. Do not blindly skip the whole block or restore raw cache bytes.
  This is a design constraint, not a crash observed on stock.
* **Math:** v1.10c redirects selected calls to existing math bodies; the
  separate optional global trig switch does not describe all those edits.
  CPU-gated CRT paths and floating-point environment need controlled comparisons.
  `new_rng.cpp` is useful for layout, not permission to change draw order.
  The [shot notes][shots] also need timing verification: `13CDEE–13CE2D`
  fires Marisa group 10 at the zero edge and group 11 only with latch `+D4`
  equal to one, then clears it. The old controller was only `D4` bytes;
  the v1.10c [controller table](../crates/th19/src/stage/replay/attacks.rs) saves `D8`.

### What can actually improve performance?

Paced stock Mamizou/Zanmu `5c62660c7cff9ba9`, local run `67d8ecb76e97a090`
(profiler committed as `9a3c2d3`), round 2. Both rounds previously matched
13,986 finalized updates against `88becff45db96c70`. Existing measurements,
not a new run and **not timings of BetterOptimization**:

| ms | Host | Guest |
|---|---:|---:|
| Native forward update | 1.513 | 1.496 |
| Native corrected update | 1.024 | 1.037 |
| Checkpoint recapture | 3.190 | 3.277 |
| Sprite blocks within recapture | 1.459 | 1.461 |
| List walk within recapture | 0.141 | 0.153 |
| Restore + verify per correction | 4.642 | 4.452 |

A host eight-tick example at those means is `4.642 + 8 × (1.024 + 3.190)`
= 38.35 ms before other work. Sprite blocks alone account for 11.67 ms of
that example. Even a hypothetical 25% reduction in **all** corrected native
updates saves only 2.05 ms here. Faster drawing can help ordinary pacing and
reduce backlog indirectly, but a correction does not run eight draws.

The [live reader](../crates/th19/src/stage/trial.rs) already uses SSE2 on the
supported x86 feature path. It compares all 4 KiB, even on an early mismatch;
[changed pages](../crates/th19/src/stage/replay/pages.rs) are then read again.
A group is `256 × 0x64C = 0x64C00` bytes. Its start within a physical page cycles
through `754, 354, F54, B54`. One physical write can flag two logical pages.
[Write watch](../crates/th19/src/stage/watch.rs) deliberately keeps a union
through catch-up, comparing against the immediately preceding checkpoint.
The measured block phase includes metadata, inherited groups and comparisons,
not just copying. New groups discovered during traversal are charged to walk.

**Next stock experiment:** count dirty physical pages, candidate logical pages,
unchanged vs copied bytes, first differing 64-byte chunk (sampled), detached
page lists and spare hits by correction depth. If changes skew early, compare
an exact early-out prefix followed by full comparison on prefix equality. If
mostly equal, evaluate throughput instead. Benchmark full paced runs against
the same tape, with repeated controls, tail correction times and confirmed
inputs/hashes; recheck fragmented Hisami rematches. Preserve exact equality,
watch identity, skipped-draw timer/rotation behavior and every intermediate
checkpoint. Don't start by moving live VM updates to another thread.

## 3. SuperChrim's balance file

The supplied `th19.v1.10c.js` and the [pinned checkout][balance] matched
SHA-256 `303985a840d1ad0203e0b97293bdeb53c3d517a96278d82e71669587bed4bcc0`.
Excluding commented code: 56 distinct binhack destinations (nine gated),
14 codecave declarations. The 56 include 19 ECL pointers, one Ran selector,
four card slots, seven EX cooldown slots, two capacity edits, two barrier
edits and 21 other edits. These are declarations, not proof every write ran.

| Path | What to test and why |
|---|---|
| Bullet initialization | `D240` returns the constant **2,001**. `F634D–F6363` therefore takes the ≥2,000 arm; changing the immediate at `F6364` seeds the iterator with **1,500**, not 2,000. `D130` advances `1088` and decrements remaining; `F63B4–F641E` links that many slots into `+8156AC`. The sentinel at slot 2,000 (`F6313`) and manager size do not move. Check 1,499/1,500 and reuse after a clear. Do not shrink the checkpoint or assume every spawn route uses this list. |
| Laser initialization/limit | `130DFA` changes the `130DF7` comparison on manager `+38` from 512 to 150. Test 149/150, despawn and new birth in one tick. It says nothing about curved laser segment storage. |
| Four card handlers | Card `+54` bit 1 is cleared; `+58` selects a `C8`-stride seat. `22B144/148/14C/150 + seat × C8` are hitbox, charge, aura and bomb parameters in captured globals. Check exact values and application count on both sides and rematch. The compact world is not a byte comparison of those fields. |
| Barrier break | `146880` and the case target redirect into logic that can shift 32 position pairs from `+212C` to `+2134` ending exactly at `+2234`. The full player covers this. It resolves player `+684` via `CB8B0` and can write VM `+614/+618/+61C`, precisely a renderer-classified range. Compare those words separately before draw, then recovery and the next hit. The cave also uses x87 `FSINCOS`; test mixed CPUs. |
| Zanmu and EX | `AnimalSpiritIdentify` uses controller `+12C` for a modulo-three decision. The old `12C`-byte type would miss it. Prismarine's `130`-byte controller includes it, but [attack_hash](../crates/th19/src/stage/replay/world.rs) doesn't. Cross the decision twice from a restored checkpoint and compare the selected child class and counter. |
| HUD | [ZeroEclExtensions][zecl] touches `GUI_PTR → +31C + 54 × side`, including seven VM handles. This is inside priority 41, not a new heap just because the global pointer isn't a region. Check handle resolution, destruction and rematch reuse. Don't conflate it with `MsgVM`. |

The [ECL census](ecl.md#compare-the-balance-patch) found 530 → 608 routines,
101 → 219 async sites and 1 → 22 named callbacks in 43 files each. Prioritize
opponent-card checks and exactly-once drops over merely equipping all cards.
The patch also has 19 shot files and three ANM replacements. Comparing the
[audit](../scripts/audit-anm.py) to the corresponding stock files:

* `pl03b`: same 15 scripts and four child sites, seven indexed jump locations
  and targets moved by 24 bytes. Old script offsets are not portable.
* `pl12`: same indexed dependencies, including 504 from 5 to 6 and the masked
  B read in 6. This does not establish identical assets or runtime timing.
* `pl16b`: 16 → 21 scripts. New script 16 launches 17, 19, 18, 20; 18 launches
  17 and 19. Six extra static launch sites, no indexed random operand in them.
  Test overlapping activations and teardown, not just RNG equality.

### Admission and test order

1. Keep [Versus staging](../src/installation.rs) stock-only for now. Resolve
   the actual ordered stack, including base, [Th19BugFixes][bugs], both Shoxlu
   dependencies, BetterOptimization and ZeroEclExtensions. Verify which files
   actually apply to v1.10c. The manifest's ordered hashes are useful but do
   not prove effective runtime options, selected CPU paths or installed code.
2. In an isolated copy, verify registration identities, sizes and list/cache
   ownership first. Compare prepass growth, correction across growth, first
   corrected draw and teardown. No generic acceptance of unknown callbacks.
3. Compare uninterrupted and forced-rewind executions **of the same profile**.
   Check full IDs, owner-relative links, first differing task, RNG, exact
   card/controller fields, awards and rematches. Test SSE2 and AVX2 separately
   before a mixed-path pair. Do not require patched worlds to equal stock.
4. Require matching validated gameplay profiles before both private and random
   play. Neither a matching EXE nor a successful forward-only session suffices.

[experiments]: https://github.com/zero318/ClangAsmTest1/tree/db5be313f10f7a8265f17e646f98f99dd5c90d2c/UDoaLG
[cpp]: https://github.com/zero318/ClangAsmTest1/blob/db5be313f10f7a8265f17e646f98f99dd5c90d2c/UDoaLG/udoalg_test.cpp
[asm]: https://github.com/zero318/ClangAsmTest1/blob/db5be313f10f7a8265f17e646f98f99dd5c90d2c/UDoaLG/render_turbo_udoalg.asm
[shots]: https://github.com/zero318/ClangAsmTest1/blob/db5be313f10f7a8265f17e646f98f99dd5c90d2c/UDoaLG/player_shot_notes.txt
[global]: https://github.com/zero318/thcrap_patches/blob/14adba695db6e5fc35035d6a4866fb358a214aff/patches/BetterOptimization/global.js
[common]: https://github.com/zero318/thcrap_patches/blob/14adba695db6e5fc35035d6a4866fb358a214aff/patches/BetterOptimization/th19.js
[version]: https://github.com/zero318/thcrap_patches/blob/14adba695db6e5fc35035d6a4866fb358a214aff/patches/BetterOptimization/th19.v1.10c.js
[balance]: https://github.com/SuperChrim/SuperChrim/blob/97fbd93b43105198a5ce0f2fe92ae786dab8f8e6/Th19Balance/th19.v1.10c.js
[bugs]: https://github.com/SuperChrim/SuperChrim/blob/97fbd93b43105198a5ce0f2fe92ae786dab8f8e6/Th19BugFixes/patch.js
[zecl]: https://github.com/zero318/thcrap_patches/blob/14adba695db6e5fc35035d6a4866fb358a214aff/patches/ZeroEclExtensions/th19.v1.10c.js
