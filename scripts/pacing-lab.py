"""Run an offline GGRS pacing experiment on fully verified trial archives."""
import argparse
from contextlib import redirect_stdout
from io import StringIO
from itertools import product
import json
import math
from pathlib import Path
import runpy
import subprocess
from tempfile import TemporaryDirectory
from zipfile import BadZipFile

SCRIPTS = Path(__file__).resolve().parent
SCENARIOS = ('equal', 'slow-host', 'slow-guest', 'burst', 'asymmetric', 'reverse')
VIRTUAL_POLICIES = ('free', 'budget', 'trim')
REALTIME_POLICIES = ('current', 'budget', 'trim')
COMMAND = ['cargo', 'run', '--quiet', '--locked', '--offline', '--release', '--example', 'pacing_lab']
PEER_FIELDS = ('corrections', 'replayed', 'peak_depth', 'wait_ms', 'pace_ms')


def positive(text):
    value = int(text)
    if value <= 0:
        raise argparse.ArgumentTypeError('must be positive')
    return value


def saving_us(text):
    value = int(text)
    if not 0 <= value <= 3000:
        raise argparse.ArgumentTypeError('expected 0 to 3000 microseconds')
    return value


def verified_inputs(host, guest):
    verify = runpy.run_path(str(SCRIPTS / 'verify-versus.py'))
    session = runpy.run_path(str(SCRIPTS / 'triage-versus.py'))['session']
    with TemporaryDirectory() as folder, redirect_stdout(StringIO()):
        key = verify['match_id'](host, 'host')
        if not key or key != verify['match_id'](guest, 'guest'):
            raise ValueError('Expected matching host and guest match IDs')
        left, right = session(host, key), session(guest, key)
        for field in ('build', 'adapter'):
            if field in left and field in right and left[field] != right[field]:
                raise ValueError(f'Mismatched session {field}: {left[field]} vs {right[field]}')
        export = Path(folder) / 'verified.json'
        verify['verify'](host, guest, export)
        trace = json.loads(export.read_text(encoding='utf8'))
    return key, left.get('build', right.get('build')), trace.get('rounds', [trace])


def number(value):
    return type(value) is int or (type(value) is float and math.isfinite(value))


def validate(rows, request):
    expected = {(r['round'], s, p, d): len(r['inputs'])
                for r in request['rounds']
                for s, p, d in product(request['scenarios'], request['policies'], request['delays'])}
    if not isinstance(rows, list):
        raise ValueError('Expected a JSON list of pacing rows')
    for row in rows:
        case = tuple(row[k] for k in ('round', 'scenario', 'policy', 'delay'))
        if type(case[0]) is not int or type(case[3]) is not int or case not in expected:
            raise ValueError(f'Unexpected or duplicate pacing row: {case}')
        frames = expected.pop(case)
        if type(row['frames']) is not int or row['frames'] != frames:
            raise ValueError(f'Incorrect frame count for {case}: expected {frames}')
        peers = row['peers']
        if not isinstance(peers, list) or len(peers) != 2 or any(
                type(peer['verified']) is not int or peer['verified'] != frames for peer in peers):
            raise ValueError(f'Unverified source inputs for {case}: expected {frames} per peer')
        if not all(number(row[k]) for k in ('hz', 'mean_lead', 'peak_lead')) or not all(
                number(peer[k]) for peer in peers for k in PEER_FIELDS):
            raise ValueError(f'Invalid pacing metrics for {case}')
        for peer in peers:
            for kind in ('queue', 'input'):
                mean, peak = peer[f'mean_{kind}_ms'], peer[f'peak_{kind}_ms']
                if not number(mean) or not number(peak) or not 0 <= mean <= peak + 1e-6:
                    raise ValueError(f'Invalid {kind} times for {case}')
            known, discounted = peer['confirmed_dispatches'], peer['discounted']
            if type(known) is not int or type(discounted) is not int or not 0 <= discounted <= known <= frames:
                raise ValueError(f'Invalid confirmed dispatch counts for {case}')
            if limit := request.get('catch_up', 0):
                catch = peer['catch_up']
                for field, maximum in (('advances', frames), ('peak_streak', limit),
                                       ('peak_pending', limit + 1), ('recovered', frames)):
                    value = catch[field]
                    if type(value) is not int or not 0 <= value <= maximum:
                        raise ValueError(f'Invalid catch-up {field} for {case}')
                for field in ('peak_recovery_ms', 'shortened_ms'):
                    value = catch[field]
                    if not number(value) or value < 0:
                        raise ValueError(f'Invalid catch-up {field} for {case}')
    if expected:
        raise ValueError(f'Missing pacing rows: {len(expected)} (first: {next(iter(expected))})')


def print_table(report):
    print(f"Match {report['match_id']}  |  build {report['build'] or 'unknown'}"
          f"  |  {'realtime' if report['realtime'] else 'simulated'}")
    print(f"Correction cost: {report['correction_cost']}. Model Hz is not actual performance. Positive mean lead = host ahead.")
    print(f"Input queue: {report['input_queue']}. Host / guest: corrections, replayed, peak depth, wait ms, pace ms.")
    print(f"Consecutive confirmed saving: {report['confirmed_saving_us']} us (hypothetical).")
    if limit := report.get('catch_up', 0):
        print(f'Catch-up: up to {limit} consecutive faster advances, {limit + 1} temporary pending inputs; '
              'no presentation savings modeled.')
    print('Rnd Scenario    Policy  Delay Frames Model Hz Mean lead Peak lead  Host / Guest')
    for row in report['results']:
        peers = ' / '.join(', '.join(f'{peer[k]:g}' for k in PEER_FIELDS) for peer in row['peers'])
        print(f"{row['round']:>3} {row['scenario']:<11} {row['policy']:<7} {row['delay']:>5} "
              f"{row['frames']:>6} {row['hz']:>8.2f} {row['mean_lead']:>+9.2f} "
              f"{row['peak_lead']:>9g}  {peers}")
        if report['input_queue'] or report['confirmed_saving_us'] or row['delay'] or limit:
            print('  Host / guest: ' + ' / '.join(
                f"input age mean/peak {p['mean_input_ms']:.2f}/{p['peak_input_ms']:.2f} ms, "
                f"{p['confirmed_dispatches']} known, {p['discounted']} discounted" for p in row['peers']))
        if limit:
            print('  Host / guest: ' + ' / '.join(
                f"{c['advances']} catch-up advances (peak streak {c['peak_streak']}), "
                f"{c['recovered']} drains (peak {c['peak_recovery_ms']:.2f} ms), "
                f"{c['shortened_ms']:.2f} ms shorter gaps" for c in (p['catch_up'] for p in row['peers'])))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', type=Path)
    parser.add_argument('guest', type=Path)
    parser.add_argument('--round', type=positive, help='Select one 1-based round (default: all)')
    parser.add_argument('--limit', type=positive, help='Use at most this many source inputs per round')
    parser.add_argument('--delays', type=int, choices=range(10), nargs='+', default=[0, 1, 2])
    parser.add_argument('--scenarios', choices=SCENARIOS, nargs='+', default=list(SCENARIOS))
    parser.add_argument('--confirmed-saving-us', type=saving_us, default=0,
                        help='Hypothetical work saved on consecutive known dispatches without rewind (0-3000 us)')
    parser.add_argument('--input-queue', type=int, choices=range(5), default=0,
                        help='Maximum pending GGRS updates ahead of native dispatch (0: coupled)')
    parser.add_argument('--catch-up', type=int, choices=range(4), default=0, metavar='N',
                        help='Virtual only: up to N (0-3) consecutive faster simulation advances after missed '
                             'deadlines, with a temporary N+1 input queue (0: off)')
    parser.add_argument('--correction-cost', choices=('baseline', 'dense'), default='baseline',
                        help='Extra ms per correction: baseline 1 + 2.5/depth tick; dense 4.5 + 4.1/depth tick')
    parser.add_argument('--policies', choices=('free', 'current', 'budget', 'trim'), nargs='+',
                        help='Virtual: free, budget, trim. Realtime: current (GGRS), budget, trim. '
                             'Defaults to all policies for the selected mode.')
    parser.add_argument('--realtime', action='store_true', help='Require one round, scenario, delay, and limit <=1200')
    parser.add_argument('--json', action='store_true', help='Emit the result as JSON instead of a table')
    args = parser.parse_args(argv)
    if any(path.suffix != '.zip' for path in (args.host, args.guest)):
        parser.error('host and guest must be original .zip archives')
    if args.catch_up and (args.realtime or args.input_queue):
        parser.error('--catch-up requires virtual mode and cannot be combined with --input-queue')
    if args.realtime:
        if (args.round is None or args.limit is None or args.limit > 1200
                or len(args.scenarios) != 1 or len(args.delays) != 1):
            parser.error('--realtime requires --round, --limit <=1200, one scenario, and one delay')
    allowed = REALTIME_POLICIES if args.realtime else VIRTUAL_POLICIES
    policies = args.policies or allowed
    if any(policy not in allowed for policy in policies):
        mode = '--realtime' if args.realtime else 'virtual mode'
        parser.error(f'{mode} allows only {", ".join(allowed)} policies')
    try:
        key, build, traces = verified_inputs(args.host, args.guest)
        if args.round is not None and args.round > len(traces):
            raise ValueError(f'Round {args.round} not found (verified {len(traces)} rounds)')
        rounds = [dict(round=i, inputs=trace['inputs'][:args.limit])
                  for i, trace in enumerate(traces, 1) if args.round is None or i == args.round]
        if not rounds or any(not r['inputs'] for r in rounds):
            raise ValueError('Selected rounds must have verified source inputs')
        request = dict(rounds=rounds, delays=list(dict.fromkeys(args.delays)),
                       scenarios=list(dict.fromkeys(args.scenarios)), policies=list(dict.fromkeys(policies)),
                       realtime=args.realtime, correction_cost=args.correction_cost, input_queue=args.input_queue,
                       confirmed_saving_us=args.confirmed_saving_us)
        if args.catch_up:
            request['catch_up'] = args.catch_up
        process = subprocess.run(COMMAND, cwd=SCRIPTS.parent, input=json.dumps(request),
                                 capture_output=True, text=True, encoding='utf8')
        if process.returncode:
            detail = process.stderr.strip()
            raise ValueError(f'pacing_lab exited with status {process.returncode}' + (f': {detail}' if detail else ''))
        rows = json.loads(process.stdout)
        validate(rows, request)
        report = dict(match_id=key, build=build, realtime=args.realtime,
                      correction_cost=args.correction_cost, input_queue=args.input_queue,
                      confirmed_saving_us=args.confirmed_saving_us, results=rows)
        if args.catch_up:
            report['catch_up'] = args.catch_up
        if args.json:
            print(json.dumps(report))
        else:
            print_table(report)
    except (OSError, EOFError, ValueError, KeyError, IndexError, TypeError, BadZipFile) as error:
        message = f'{parser.prog}: {error}\n'
    else:
        return
    parser.exit(1, message)


if __name__ == '__main__':
    main()
