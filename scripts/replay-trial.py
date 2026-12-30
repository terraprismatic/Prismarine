"""Reproduce a private trial on two local standalone games, including interrupted rounds."""
import argparse
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile

verify = runpy.run_path(str(Path(__file__).with_name("verify-versus.py")))
ROLES = ("host", "guest")
# The local --match-test launcher only accepts the stock private-trial rules.
TRIAL_RULES = dict(difficulty=3, minutes=5, wins=2, cards=3, lives=[2, 2], barriers=[1, 1])
MAX_PREFIX = 36018


def prepare(host, guest):
    print("Reading source archives (stop messages below describe the recording)", flush=True)
    match = verify["match_id"](host, "host")
    if not match or match != verify["match_id"](guest, "guest"):
        raise ValueError("Choose host and guest archives from the same match")
    print(f"Source match {match}", flush=True)
    sides = [list(verify["rounds"](p, i, allow_interrupted=True))
             for i, p in enumerate((host, guest))]
    if not sides[0] or len(sides[0]) != len(sides[1]):
        raise ValueError("Missing round setup")
    picks = sides[0][0][0]["picks"]
    tape = []
    for number, (left, right) in enumerate(zip(*sides), 1):
        a, first, p1, end = left
        b, second, p2, other = right
        for key in ("seed", "picks", "rules", "score", "delay", "frame"):
            if a[key] != b[key]:
                raise ValueError(f"Round {number} differs in {key}")
        if a["picks"] != picks or a["frame"] != 90:
            raise ValueError("Unexpected starting frame or picks")
        if a["initial"] != b["initial"]:
            print(f"Round {number} had a startup mismatch in the source")
        x, y = ([w["inputs"] for w in worlds] for worlds in (first, second))
        n = min(len(x), len(y))
        if x[:n] != y[:n]:
            raise ValueError("Conflicting confirmed inputs")
        inputs = max(x, y, key=len)
        victory = (end or {}).get("motion", [])
        if victory != (other or {}).get("motion", []):
            raise ValueError("Conflicting victory movement")
        # Recover the final unconfirmed inputs only when BOTH players
        # logged submissions. Never infer a button from a prediction.
        extra = 0
        if not end and not other and p1 and p2:
            submitted = [[0, 0]] * a["delay"] + [list(pair) for pair in zip(p1, p2)]
            shared = min(len(inputs), len(submitted))
            if inputs[:shared] != submitted[:shared]:
                raise ValueError("Submissions differ from the confirmed timeline")
            extra = max(0, len(submitted) - len(inputs))
            inputs.extend(submitted[len(inputs):])
        print(f"Round {number}   {len(inputs)-extra} recorded updates   {extra} recovered submissions")
        tape.append(dict(seed=a["seed"], inputs=inputs, victory=victory))
    return picks, tape


def first_round(path, seat):
    rounds = verify["rounds"](path, seat, allow_interrupted=True)
    try:
        result = next(rounds, None)
    finally:
        rounds.close()
    if result is None:
        raise ValueError(f"Missing first-round setup in {path}")
    return result


def finalized_count(worlds, finish):
    return min(len(worlds), finish["matched"]) if finish else len(worlds)


def prepare_prefix(host, guest, count, input_delay=0):
    if not 1 <= count <= MAX_PREFIX:
        raise ValueError(f"--prefix must be between 1 and {MAX_PREFIX}")
    match = verify["match_id"](host, "host")
    if not match or match != verify["match_id"](guest, "guest"):
        raise ValueError("Choose host and guest archives from the same match")
    print(f"Source match {match} (stop messages describe the recording)", flush=True)
    rounds = [first_round(path, seat) for seat, path in enumerate((host, guest))]
    available = min(finalized_count(worlds, end) for _, worlds, _, end in rounds)
    if count > available:
        raise ValueError(f"Requested {count} updates, but only {available} shared finalized updates are available")

    start = rounds[0][0]
    seed, picks = start["seed"], start["picks"]
    if (not isinstance(seed, list) or len(seed) != 4
            or any(type(v) is not int or not 0 <= v < 2**32 for v in seed)
            or not all(0 < seed[i] < 0x7fffffff for i in (0, 2))):
        raise ValueError("Invalid native seed")
    if (not isinstance(picks, list) or len(picks) != 2
            or any(not isinstance(p, dict) or type(p.get(k)) is not int or not 0 <= p[k] < limit
                   for p in picks for k, limit in (("character", 19), ("card", 39)))):
        raise ValueError("Invalid source pick IDs")

    source = []
    for start, worlds, submitted, _ in rounds:
        if start["frame"] != 90 or start.get("round", 1) != 1 or start["score"] != [0, 0]:
            raise ValueError("Expected round 1 at frame 90 with a 0-0 score")
        if start["rules"] != TRIAL_RULES:
            raise ValueError("Prefix replay requires the stock private-trial rules")
        if type(start["delay"]) is not int or start["delay"] < 0:
            raise ValueError("Invalid source delay")
        source.append((start, worlds[:count], submitted, None))

    # Compact logs can include optional combat detail in only one seat's
    # final batch. The hash already covers it; compare the rest as usual.
    for i, (left, right) in enumerate(zip(source[0][1], source[1][1])):
        if left.get("hash") and right.get("hash") and ("combat" in left) != ("combat" in right):
            side = 0 if "combat" in left else 1
            source[side][1][i] = {k: v for k, v in source[side][1][i].items() if k != "combat"}
    _, _, differences = verify["verify_round"](*source, [0, 0])
    if differences:
        raise ValueError(f"Source disagrees within the requested {count}-update prefix")

    inputs = [w["inputs"] for w in source[0][1]]
    if any(type(mask) is not int for pair in inputs for mask in pair):
        raise ValueError("Invalid finalized input mask")
    # Keep the tape identical across runs. Native playback submits pair i+D
    # at poll i; GGRS must be able to supply the missing leading neutrals.
    if input_delay not in (0, 1) or any(pair != [0, 0] for pair in inputs[:input_delay]):
        raise ValueError('Requested input delay cannot reproduce the opening inputs')
    if input_delay and count + 120 + 18 >= 36000:
        raise ValueError('Delayed prefix and drain would reach the round watchdog')
    tape = [dict(seed=seed, inputs=inputs, victory=[])]
    print(f"Verified first-round prefix: {count} finalized updates", flush=True)
    return picks, tape, [(start, worlds) for start, worlds, _, _ in source]


def compare_prefix(archive, source, input_delay=0):
    check_world = runpy.run_path(str(Path(__file__).with_name("compare-recording.py")))["check_world"]
    for seat, (role, (expected, original)) in enumerate(zip(ROLES, source)):
        start, worlds, _, finish = first_round(archive, seat)
        for key in ("picks", "rules", "seed", "equipped_cards", "score", "frame", "enemy_ids"):
            if expected.get(key) != start.get(key):
                raise ValueError(f"{role} round 1 differs at setup in {key}")
        count = len(original)
        if (start.get("round", 1) != 1 or start["delay"] != input_delay
                or start["ticks"] != count + 120 - input_delay):
            raise ValueError(f"{role} did not start with the requested prefix tape")
        check_world(expected["initial"], start["initial"], f"{role} round 1 initial")
        available = finalized_count(worlds, finish)
        if available < count:
            raise ValueError(f"{role} finalized only {available} of {count} requested updates")
        for i, (before, after) in enumerate(zip(original, worlds), 1):
            label = f"{role} round 1 update {i} (frame {before['frame']})"
            if (before["frame"], before["inputs"]) != (after["frame"], after["inputs"]):
                raise ValueError(f"{label} frame or inputs differ")
            check_world(before, after, label)
        print(f"{role}: {count} finalized inputs and world hashes match the source")


def hold_p2_direction(tape, start, stop, direction, *, unfocus=False):
    """Vary the first round's delayed native inputs, including recovered submissions."""
    inputs = tape[0]["inputs"]
    if not 0 <= start < stop <= len(inputs):
        raise ValueError(f"P2 movement must be within the first {len(inputs)} updates")
    # Native button bytes. Replace whole pairs since delay padding can alias.
    held, opposite = {"right": (0x80, 0x40), "down": (0x20, 0x10)}[direction]
    clear = opposite | (0x08 if unfocus else 0)
    for i in range(start, stop):
        p1, p2 = inputs[i]
        inputs[i] = [p1, (p2 & ~clear) | held]
    focus = "focus released" if unfocus else "original focus"
    print(f"Modified round 1 P2 movement: {direction} on indices [{start}, {stop}), {focus}")


STALL_SEATS = ('host', 'guest')
SCHEDULERS = ('legacy', 'pump', 'balanced')


def replay_env(*, isolated=False, uncapped=False, profile=False, no_added_latency=False,
               latency_ms=None, input_delay=0, stall_seat=None, scheduler=None, guest_latency_ms=None):
    if stall_seat is not None and stall_seat not in STALL_SEATS:
        raise ValueError('Invalid replay stall seat')
    if scheduler is not None and scheduler not in SCHEDULERS:
        raise ValueError('Invalid replay scheduler')
    if (stall_seat is not None or scheduler is not None) and not profile:
        raise ValueError('--stall-seat and --scheduler require --profile')
    if guest_latency_ms is not None:
        if latency_ms is None or not profile:
            raise ValueError('--guest-latency-ms requires --latency-ms and --profile')
        if not 0 <= guest_latency_ms <= 75:
            raise ValueError('Invalid guest latency override')
    if (latency_ms is not None or input_delay) and not profile:
        raise ValueError('Replay timing override requires --profile')
    if latency_ms is not None and (no_added_latency or not 0 <= latency_ms <= 75):
        raise ValueError('Invalid or conflicting latency override')
    if input_delay not in (0, 1):
        raise ValueError('Invalid replay input delay')
    if no_added_latency and not profile:
        raise ValueError("--no-added-latency requires --profile")
    if profile and uncapped:
        raise ValueError("--profile cannot be combined with --uncapped")
    env = {k: v for k, v in os.environ.items()
           if not (isolated and k.upper().startswith("PRISMARINE_"))
           and k.upper() not in ("PRISMARINE_LOADING_TEST", "PRISMARINE_REPLAY_UNCAPPED",
                                 "PRISMARINE_POST_MATCH", "PRISMARINE_REPLAY_PROFILE",
                                 "PRISMARINE_REPLAY_NO_LATENCY", "PRISMARINE_REPLAY_LATENCY_MS",
                                 "PRISMARINE_REPLAY_DELAY", "PRISMARINE_REPLAY_STALL_SEAT",
                                 "PRISMARINE_REPLAY_SCHEDULER", "PRISMARINE_REPLAY_GUEST_LATENCY_MS")}
    if uncapped:
        env["PRISMARINE_REPLAY_UNCAPPED"] = "1"
    if profile:
        env["PRISMARINE_REPLAY_PROFILE"] = "1"
    if latency_ms is not None:
        env['PRISMARINE_REPLAY_LATENCY_MS'] = str(latency_ms)
    if guest_latency_ms is not None:
        env['PRISMARINE_REPLAY_GUEST_LATENCY_MS'] = str(guest_latency_ms)
    if input_delay:
        env['PRISMARINE_REPLAY_DELAY'] = str(input_delay)
    if stall_seat is not None:
        env['PRISMARINE_REPLAY_STALL_SEAT'] = stall_seat
    if scheduler is not None:
        env['PRISMARINE_REPLAY_SCHEDULER'] = scheduler
    if no_added_latency:
        env["PRISMARINE_REPLAY_NO_LATENCY"] = "1"
    return env


def build(game, *, env=None):
    if not (game / "th19.exe").is_file():
        raise ValueError("Select a standalone v1.10c folder")
    root = Path(__file__).resolve().parents[1]
    target = root / "target"
    for options in (["--target", "x86_64-pc-windows-msvc", "--bin", "prismarine-versus"],
                    ["--target", "i686-pc-windows-msvc", "-p", "prismarine-th19",
                     "--features", "trial-replay"]):
        subprocess.run(["cargo", "build", "--locked", "--release", "--target-dir", target,
                        *options], cwd=root, env=env, check=True)
    return target


def launch(target, out, game, picks, tape, env, *, log=None):
    exe = out / "prismarine-versus.exe"
    shutil.copyfile(target / "x86_64-pc-windows-msvc/release/prismarine-versus.exe", exe)
    shutil.copyfile(target / "i686-pc-windows-msvc/release/prismarine_th19.dll", out / "th19_prismarine.dll")
    shutil.copyfile(target / "juno-ref/target/i686-pc-windows-msvc/release/d3d9.dll", out / "th19loader.dll")
    recording = out / "rounds.json"
    recording.write_text(json.dumps(tape))
    env = dict(env, PRISMARINE_TH19=str(game.resolve()), PRISMARINE_TRIAL_REPLAY=str(recording),
               PRISMARINE_TEST_PICKS=json.dumps(picks), PRISMARINE_FULL_LOG="1")
    return subprocess.run([exe, "--match-test"], cwd=out, env=env, stdout=log,
                          stderr=subprocess.STDOUT if log else None)


def archive_path(out):
    archives = list((out / "logs").glob("*-logs-host.zip"))
    if len(archives) != 1:
        raise ValueError(f"Expected one paired archive in {out / 'logs'}, found {len(archives)}")
    return archives[0]


def require_uncapped(info, recorded_rounds):
    for role, peer in info['peers'].items():
        for row in peer['rounds'][:recorded_rounds]:
            if not row.get('uncapped_loop'):
                raise ValueError(f"{role} round {row['round']}: uncapped loop not active; check display mode")


def post_match_report(archive):
    for role in ('host', 'guest'):
        with verify['open_log'](archive, role) as log:
            polls = [row for row in map(json.loads, log) if row.get('event') == 'post_match_poll']
        if not polls or polls[-1]['tick'] != 900:
            raise ValueError(f'{role}: incomplete post-match probe; did the match reach two wins?')
        for row in polls:
            if row['inputs'] != [0, 0] or row['tick'] == 900:
                print(role, row['tick'], 'inputs', row['inputs'], 'menu', row['menu'],
                      'selection', row['selection'])


def run(game, picks, tape, loading_test=None, *, uncapped=False, post_match=None,
        profile=False, no_added_latency=False, prefix_source=None, latency_ms=None, input_delay=0,
        stall_seat=None, scheduler=None, guest_latency_ms=None):
    if guest_latency_ms is not None and prefix_source is None:
        raise ValueError('--guest-latency-ms requires --prefix')
    if input_delay and prefix_source is None:
        raise ValueError('--input-delay requires --prefix')
    if (stall_seat is not None or scheduler is not None) and prefix_source is None:
        raise ValueError('--stall-seat and --scheduler require --prefix')
    env = replay_env(uncapped=uncapped, profile=profile, no_added_latency=no_added_latency,
                     latency_ms=latency_ms, input_delay=input_delay, stall_seat=stall_seat,
                     scheduler=scheduler, guest_latency_ms=guest_latency_ms)
    target = build(game, env=replay_env())
    out = Path(tempfile.mkdtemp(dir=target, prefix="trial-replay-"))
    print(f"Local replay directory {out}", flush=True)

    if uncapped:
        print("Uncapped: correctness-only; ignore pacing and timing data", flush=True)
    if loading_test:
        env["PRISMARINE_LOADING_TEST"] = loading_test
    if post_match:
        env['PRISMARINE_POST_MATCH'] = post_match
    launch(target, out, game, picks, tape, env).check_returncode()
    archive = archive_path(out)
    if post_match:
        post_match_report(archive)
    if uncapped:
        diagnostics = runpy.run_path(str(Path(__file__).with_name('triage-versus.py')))
        info = diagnostics['triage'](archive)
        if info['category'] != 'success':
            diagnostics['display'](info)
            raise ValueError(info['category'])
        require_uncapped(info, len(tape))
        print('Verified uncapped replay:', [r['matching_prefix'] for r in info['rounds']])
    else:
        verify["verify"](archive, archive, None, True)
    if prefix_source is not None:
        compare_prefix(archive, prefix_source, input_delay)
    if profile:
        profiler = runpy.run_path(str(Path(__file__).with_name('profile-trial.py')))
        profiler['report'](archive, expected_rounds=len(tape))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("guest", type=Path)
    parser.add_argument("--game", type=Path, help="build and launch against this standalone folder")
    parser.add_argument("--prefix", type=int, metavar="N",
                        help="replay exactly N verified finalized updates from round 1 (plus native neutral tail)")
    parser.add_argument("--profile", action="store_true", help="report capped replay timings")
    latency = parser.add_mutually_exclusive_group()
    latency.add_argument('--no-added-latency', action='store_true', help='same as --latency-ms 0')
    latency.add_argument('--latency-ms', type=int, choices=range(76), metavar='MS',
                         help='profile with 0–75 ms added each way to input packets (default 75)')
    parser.add_argument('--guest-latency-ms', type=int, choices=range(76), metavar='MS',
                        help='override added latency at the guest receiver only (0–75 ms; requires '
                             '--latency-ms, --profile and --prefix)')
    parser.add_argument('--input-delay', type=int, choices=(0, 1), default=0,
                        help='GGRS delay for a profiled prefix (1 requires neutral opening inputs)')
    parser.add_argument('--stall-seat', choices=STALL_SEATS,
                        help='select the stall seat for a paced profiled prefix')
    parser.add_argument('--scheduler', choices=SCHEDULERS,
                        help='select the scheduler for a paced profiled prefix')
    parser.add_argument("--uncapped", action="store_true", help="uncapped replay (correctness-only)")
    parser.add_argument('--post-match', choices=('neutral', 'confirm', 'dialogue'),
                        help='observe results with neutral input, one P1 tap or winner dialogue taps and a P1 cursor test')
    experiment = parser.add_mutually_exclusive_group()
    experiment.add_argument("--p2-right", nargs=2, type=int, metavar=("START", "STOP"),
                            help="force P2 right on first-round input indices [START, STOP)")
    parser.add_argument("--p2-down", nargs=2, type=int, metavar=("START", "STOP"),
                        help="force P2 down on first-round input indices [START, STOP)")
    parser.add_argument("--p2-unfocus", action="store_true",
                        help="release focus during --p2-right (can change the shot pattern)")
    experiment.add_argument("--loading-test", choices=("control", "private", "recorded-prefix", "playable"),
                            help="playable uses private loading RNG without skew; other modes skew rematch loading")
    args = parser.parse_args(argv)
    if args.prefix is not None and any((args.p2_right, args.p2_down, args.p2_unfocus,
                                        args.loading_test, args.post_match)):
        parser.error("--prefix cannot be combined with P2 movement, --loading-test or --post-match")
    if args.post_match and not args.game:
        parser.error('--post-match requires --game')
    if args.input_delay and (not args.profile or args.prefix is None):
        parser.error('--input-delay 1 requires --profile and --prefix')
    for flag, value in (('--stall-seat', args.stall_seat), ('--scheduler', args.scheduler)):
        if value is not None and (not args.profile or args.prefix is None):
            parser.error(f'{flag} requires --profile and --prefix')
    if args.guest_latency_ms is not None and (args.latency_ms is None or not args.profile or args.prefix is None):
        parser.error('--guest-latency-ms requires --latency-ms, --profile and --prefix')
    if args.latency_ms is not None and not args.profile:
        parser.error('--latency-ms requires --profile')
    if args.no_added_latency and not args.profile:
        parser.error("--no-added-latency requires --profile")
    if args.profile and args.uncapped:
        parser.error("--profile cannot be combined with --uncapped")
    if args.profile and not args.game:
        parser.error("--profile requires --game")
    if args.uncapped and not args.game:
        parser.error("--uncapped requires --game")
    if args.loading_test and not args.game:
        parser.error("--loading-test requires --game")
    if (args.p2_right or args.p2_down) and not args.game:
        parser.error("P2 movement requires --game")
    if args.p2_down and args.loading_test:
        parser.error("--p2-down cannot be combined with --loading-test")
    if args.p2_unfocus and not args.p2_right:
        parser.error("--p2-unfocus requires --p2-right")
    try:
        prefix_source = None
        if args.prefix is None:
            picks, tape = prepare(args.host, args.guest)
        else:
            picks, tape, prefix_source = prepare_prefix(args.host, args.guest, args.prefix, args.input_delay)
        if args.p2_right:
            hold_p2_direction(tape, *args.p2_right, "right", unfocus=args.p2_unfocus)
        if args.p2_down:
            hold_p2_direction(tape, *args.p2_down, "down")
        if (args.loading_test == "recorded-prefix"
                and verify["match_id"](args.host, "host") != "760df5aa8f328cea"):
            parser.error("recorded-prefix uses the draw counts from match 760df5aa8f328cea")
        if args.game:
            if args.loading_test and len(tape) < 2:
                parser.error("--loading-test needs a recording with a rematch")
            run(args.game, picks, tape, args.loading_test, uncapped=args.uncapped,
                post_match=args.post_match, profile=args.profile, no_added_latency=args.no_added_latency,
                prefix_source=prefix_source, latency_ms=args.latency_ms, input_delay=args.input_delay,
                stall_seat=args.stall_seat, scheduler=args.scheduler, guest_latency_ms=args.guest_latency_ms)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
