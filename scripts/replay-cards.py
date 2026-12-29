"""Vary TH19 cards on a shared first-round input prefix. Dry run unless --run."""
import argparse
import json
from pathlib import Path
import runpy

import subprocess
import tempfile
import zipfile

trial = runpy.run_path(str(Path(__file__).with_name('replay-trial.py')))
verify = trial['verify']
ROLES = ('host', 'guest')


def valid_id(value, count):
    return type(value) is int and 0 <= value < count


def paired_id(host, guest):
    match = verify['match_id'](host, 'host')
    if not match or match != verify['match_id'](guest, 'guest'):
        raise ValueError('Choose host and guest logs with the same match ID')
    return match


def first_round(path, seat, observe=None):
    rows = verify['rounds'](path, seat, allow_interrupted=True, observe=observe)
    try:
        return next(rows, None)
    finally:
        rows.close()


def prepare(host, guest):
    match = paired_id(host, guest)
    first, second = [first_round(path, seat) for seat, path in enumerate((host, guest))]
    if not first or not second:
        raise ValueError('Missing first-round setup')
    a, left, _, one = first
    b, right, _, two = second
    for key in ('seed', 'picks', 'rules', 'score', 'delay', 'frame'):
        if a[key] != b[key]:
            raise ValueError(f'Source setup differs in {key}')
    if (a['frame'] != 90 or a['score'] != [0, 0]
            or any(s.get('round', 1) != 1 for s in (a, b))):
        raise ValueError('Expected the first round starting at frame 90')
    seed, picks = a['seed'], a['picks']
    if (not isinstance(seed, list) or len(seed) != 4
            or not all(valid_id(v, 2**32) for v in seed)
            or not all(0 < seed[i] < 0x7fffffff for i in (0, 2))):
        raise ValueError('Invalid native seed')
    if (not isinstance(picks, list) or len(picks) != 2
            or any(not valid_id(p['character'], 19) or not valid_id(p['card'], 39) for p in picks)):
        raise ValueError('Invalid source pick IDs')
    # Use only finalized updates available on both seats, never submissions or
    # winner motion. Delayed source masks already include the leading neutrals.
    count = min(len(left), len(right), *(e['matched'] for e in (one, two) if e))
    if not 0 < count <= 36018:
        raise ValueError('Missing or oversized shared finalized input prefix')
    inputs = []
    for i, (x, y) in enumerate(zip(left[:count], right[:count]), 91):
        pair = x['inputs']
        if (x['frame'] != i or y['frame'] != i or pair != y['inputs']
                or len(pair) != 2 or not all(valid_id(v, 256) for v in pair)):
            raise ValueError(f'Invalid or conflicting finalized inputs at frame {i}')
        inputs.append(pair)
    return match, picks, dict(seed=seed, inputs=inputs, victory=[])


def inspect(archive, picks, tape):
    report = dict(match=paired_id(archive, archive), peers={}, matching_prefix=0)
    rounds = []
    for seat, role in enumerate(ROLES):
        stops = []

        def observe(row):
            if row['event'] in ('network_error', 'replay_end', 'selection_mismatch',
                                'card_mismatch', 'invalid_card'):
                stops.append(row)

        row = first_round(archive, seat, observe)
        rounds.append(row)
        start, worlds, submitted, end = row or ({}, [], [], None)
        stop = end or next((s for s in stops if s['event'] == 'network_error'), None)
        stop = stop or (stops[-1] if stops else {})
        report['peers'][role] = dict(
            picks=start.get('picks'), equipped_cards=start.get('equipped_cards'),
            stop=stop.get('event', 'missing'), reason=stop.get('reason', stop.get('result')),
            stop_frame=stop.get('native_frame', stop.get('frame')),
            winner=stop.get('winner'), finalized=len(worlds), submitted=len(submitted),
            recorded_prefix_submitted=min(len(submitted), len(tape['inputs'])))
    try:
        for seat, row in enumerate(rounds):
            if row is None:
                raise ValueError(f'{ROLES[seat]} did not start round 1')
            start, _, submitted, _ = row
            cards = start.get('equipped_cards')
            if (start['picks'] != picks or not isinstance(cards, list) or len(cards) != 2
                    or not all(valid_id(v, 2**32) and v != 0 for v in cards)):
                raise ValueError(f'{ROLES[seat]} missing expected picks or equipped classes')
            if (start['seed'] != tape['seed'] or start['frame'] != 90 or start['delay'] != 0
                    or start['ticks'] != len(tape['inputs']) + 120):
                raise ValueError(f'{ROLES[seat]} did not start with the requested tape')
            for i, mask in enumerate(submitted):
                expected = tape['inputs'][i][seat] if i < len(tape['inputs']) else 0
                if mask != expected:
                    raise ValueError(f'{ROLES[seat]} replay input differs at update {i + 1}')
        _, complete, differences = verify['verify_round'](*rounds, [0, 0], evidence=report)
        report['agreed_stop'] = bool(complete and not differences)
        if not report['agreed_stop'] or not report['matching_prefix']:
            raise ValueError('No agreed and verified first-round finish')
    except (KeyError, ValueError) as error:
        report['error'] = str(error)
    report['finalized_recorded_prefix'] = min(report['matching_prefix'], len(tape['inputs']))
    return report


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, epilog=(
        'Only round 1 is measured. The native runner can play a neutral tail '
        'and use bots in later rounds; neither is recorded input.'))
    parser.add_argument('host', type=Path)
    parser.add_argument('guest', type=Path)
    parser.add_argument('--cards', action='append', required=True, nargs=2, type=int,
                        metavar=('P1', 'P2'), help='repeat for each pair of zero-based IDs (0–38)')
    parser.add_argument('--game', type=Path, help='clean standalone TH19 v1.10c directory')
    parser.add_argument('--run', action='store_true', help='build and run sequential local paired trials')
    args = parser.parse_args(argv)
    if args.run and not args.game:
        parser.error('--run requires --game')
    if any(not all(valid_id(v, 39) for v in pair) for pair in args.cards):
        parser.error('card IDs must be 0–38')
    try:
        match, source, tape = prepare(args.host, args.guest)
        cases = [[dict(p, card=card) for p, card in zip(source, pair)] for pair in args.cards]
        print(json.dumps(dict(mode='run' if args.run else 'dry-run', source_match=match,
                              source_picks=source, seed=tape['seed'],
                              recorded_prefix=len(tape['inputs']), cases=cases)), flush=True)
        if not args.run:
            return 0
        game = args.game.resolve()
        if any((game / name).exists() for name in ('d3d9.dll', 'modules')):
            raise ValueError('Use a clean standalone game without d3d9.dll or modules')
        target = trial['build'](game, env=trial['replay_env'](isolated=True))
        env = trial['replay_env'](isolated=True, uncapped=True)
        env.update(PRISMARINE_ENEMY_ARENA='1', PRISMARINE_LOADING_TEST='playable')
        root = Path(tempfile.mkdtemp(dir=target, prefix='replay-cards-'))
        failed = False
        for i, picks in enumerate(cases, 1):
            out = root / f'case-{i}'
            out.mkdir()
            print(f'Case {i}: {out}', flush=True)
            with (out / 'launcher.log').open('wb') as log:
                process = trial['launch'](target, out, game, picks, [tape], env, log=log)
            try:
                result = inspect(trial['archive_path'](out), picks, tape)
            except (OSError, EOFError, KeyError, ValueError, zipfile.BadZipFile) as error:
                result = dict(error=str(error))
            result.update(source_match=match, requested_picks=picks, launcher_exit=process.returncode)
            text = json.dumps(result, indent=2)
            (out / 'report.json').write_text(text + '\n', encoding='utf8')
            print(text, flush=True)
            failed |= bool(process.returncode or 'error' in result)
            if any((game / name).exists() for name in ('d3d9.dll', 'modules')):
                raise ValueError('TH19 staging remains after the trial; stopping the batch')
        return int(failed)
    except (OSError, EOFError, KeyError, TypeError, ValueError, subprocess.CalledProcessError,
            zipfile.BadZipFile) as error:
        parser.exit(1, f'{error}\n')


if __name__ == '__main__':
    raise SystemExit(main())
