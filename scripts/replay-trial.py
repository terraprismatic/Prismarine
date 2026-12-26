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


def replay_env(*, isolated=False, uncapped=False, profile=False, no_added_latency=False):
    if no_added_latency and not profile:
        raise ValueError("--no-added-latency requires --profile")
    if profile and uncapped:
        raise ValueError("--profile cannot be combined with --uncapped")
    env = {k: v for k, v in os.environ.items()
           if not (isolated and k.upper().startswith("PRISMARINE_"))
           and k.upper() not in ("PRISMARINE_LOADING_TEST", "PRISMARINE_REPLAY_UNCAPPED",
                                 "PRISMARINE_POST_MATCH", "PRISMARINE_REPLAY_PROFILE",
                                 "PRISMARINE_REPLAY_NO_LATENCY")}
    if uncapped:
        env["PRISMARINE_REPLAY_UNCAPPED"] = "1"
    if profile:
        env["PRISMARINE_REPLAY_PROFILE"] = "1"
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
        profile=False, no_added_latency=False):
    env = replay_env(uncapped=uncapped, profile=profile, no_added_latency=no_added_latency)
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
        if profile:
            profiler = runpy.run_path(str(Path(__file__).with_name('profile-trial.py')))
            profiler['report'](archive, expected_rounds=len(tape))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("guest", type=Path)
    parser.add_argument("--game", type=Path, help="build and launch against this standalone folder")
    parser.add_argument("--profile", action="store_true", help="report capped replay timings")
    parser.add_argument("--no-added-latency", action="store_true",
                        help="profile local WebRTC without the extra 75 ms each way")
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
    args = parser.parse_args()
    if args.post_match and not args.game:
        parser.error('--post-match requires --game')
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
        picks, tape = prepare(args.host, args.guest)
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
                post_match=args.post_match, profile=args.profile, no_added_latency=args.no_added_latency)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
