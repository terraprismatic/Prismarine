"""Report capped replay profiling windows from a combined host/guest ZIP.

Set PRISMARINE_REPLAY_PROFILE_CHECKPOINTS=1 when running replay-trial.py
with --profile to collect the optional capture and recapture breakdowns,
including animation phases, sprite-page statistics, and sampled copy-byte
estimates when available.
"""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import runpy
import zipfile

open_log = runpy.run_path(str(Path(__file__).with_name('verify-versus.py')))['open_log']

RATES = {
    'polls': ('capture', 'bridge', 'world', 'correction'),
    'forward_ticks': ('forward',),
    'corrections': ('restore', 'verify'),
    'corrected_ticks': ('resim', 'recapture'),
}
CHECKPOINT_LANES = ('capture', 'recapture')
COMPONENTS = ('core', 'ecl', 'animations', 'other')
ANIMATION_PHASES = ('query', 'blocks', 'walk', 'effects', 'background', 'meshes', 'setup')
SPRITE_PAGE_COUNTS = ('dirty', 'candidates', 'unchanged', 'copied', 'bytes',
                      'detached', 'recycled', 'sampled')
SPRITE_PAGE_TOTALS = (*SPRITE_PAGE_COUNTS, 'first_chunk_sum')
SPRITE_CHUNK_SIZES = (512, 1024, 2048)
SPRITE_SAMPLE_BYTE_FIELDS = ('total', *(f'changed_{size}' for size in SPRITE_CHUNK_SIZES))
ALLOC = ('forward_alloc', 'forward_free', 'resim_alloc', 'resim_free')


def nonnegative(value):
    if type(value) is not int or value < 0:
        raise ValueError('expected a nonnegative integer')
    return value


def read_seat(archive, seat):
    rounds = defaultdict(list)
    # Cross-check against the independent gameplay events, including a
    # terminal capture that has no following forward dispatch.
    expected = {}
    active = None
    with open_log(archive, seat) as log:
        for line, text in enumerate(log, 1):
            try:
                row = json.loads(text)
                event = row['event']
                if event == 'replay_uncapped':
                    raise ValueError('uncapped data cannot be profiled')
                if event == 'network_start':
                    active = nonnegative(row.get('round', 1))
                    expected[active] = Counter()
                if active is not None:
                    if event == 'network_corrected':
                        expected[active]['corrections'] += 1
                        expected[active]['corrected_ticks'] += len(row['applied'])
                    elif event == 'network_tick':
                        expected[active]['polls'] += 1
                        expected[active]['forward_ticks'] += 1
                    elif event in ('confirmed_knockout', 'confirmed_timeout', 'network_complete'):
                        expected[active]['polls'] += 1
                        active = None
                if event == 'replay_profile':
                    number = nonnegative(row['round'])
                    if not number:
                        raise ValueError('round must be positive')
                    rounds[number].append(row)
            except (KeyError, TypeError, ValueError) as error:
                raise ValueError(f'{seat} log line {line}: {error}') from error
    if active is not None and active in rounds:
        raise ValueError(f'{seat} round {active}: incomplete profiled round')
    return rounds, expected


def summarize(windows):
    work, times, counts = Counter(), Counter(), Counter()
    tasks = defaultdict(lambda: [0, 0, 0])
    checkpoints = defaultdict(Counter)
    for row in windows:
        for denominator, names in RATES.items():
            work[denominator] += nonnegative(row[denominator])
            for name in names:
                times[name] += nonnegative(row['times_ns'][name])
        for name in ALLOC:
            counts[name] += nonnegative(row['counts'][name])
            times[name] += nonnegative(row['times_ns'][name])
        for lane in ('forward', 'resim'):
            for field in ('queries', 'cached'):
                name = f'{lane}_{field}'
                counts[name] += nonnegative(row['counts'][name])
        if 'checkpoint_components' in row:
            for lane in CHECKPOINT_LANES:
                sample = row['checkpoint_components'][lane]
                stats = checkpoints[lane]
                calls = nonnegative(sample['calls'])
                stats['calls'] += calls
                for component in COMPONENTS:
                    stats[component] += nonnegative(sample['times_ns'][component])
                if 'animation_ns' in sample:
                    phases = sample['animation_ns']
                    if not isinstance(phases, dict) or phases.keys() != set(ANIMATION_PHASES):
                        raise ValueError(f'{lane} animation_ns must be an object with keys: '
                                         + ', '.join(ANIMATION_PHASES))
                    for phase in ANIMATION_PHASES:
                        try:
                            stats[phase] += nonnegative(phases[phase])
                        except ValueError as error:
                            raise ValueError(f'{lane} animation_ns.{phase}: {error}') from error
                    if sum(phases.values()) != sample['times_ns']['animations']:
                        raise ValueError(f'{lane} animation_ns must sum to times_ns.animations')
                    stats['animation_calls'] += calls
                if 'sprite_pages' in sample:
                    pages = sample['sprite_pages']
                    if not isinstance(pages, dict) or pages.keys() != set(SPRITE_PAGE_TOTALS):
                        raise ValueError(f'{lane} sprite_pages must be an object with keys: '
                                         + ', '.join(SPRITE_PAGE_TOTALS))
                    for field in SPRITE_PAGE_TOTALS:
                        try:
                            stats[f'sprite_{field}'] += nonnegative(pages[field])
                        except ValueError as error:
                            raise ValueError(f'{lane} sprite_pages.{field}: {error}') from error
                    stats['sprite_calls'] += calls
                if 'sprite_sample_bytes' in sample:
                    sampled = sample['sprite_sample_bytes']
                    if not isinstance(sampled, dict) or sampled.keys() != set(SPRITE_SAMPLE_BYTE_FIELDS):
                        raise ValueError(f'{lane} sprite_sample_bytes must be an object with keys: '
                                         + ', '.join(SPRITE_SAMPLE_BYTE_FIELDS))
                    for field in SPRITE_SAMPLE_BYTE_FIELDS:
                        label = f'{lane} sprite_sample_bytes.{field}'
                        try:
                            value = nonnegative(sampled[field])
                        except ValueError as error:
                            raise ValueError(f'{label}: {error}') from error
                        if value > sampled['total']:
                            raise ValueError(f'{label}: must not exceed total')
                        stats[f'sprite_sample_bytes_{field}'] += value
        for task in row['tasks']:
            priority, occurrence, calls, total, maximum = task
            if type(priority) is not int:
                raise ValueError('expected an integer task priority')
            stats = tasks[priority, nonnegative(occurrence)]
            stats[0] += nonnegative(calls)
            stats[1] += nonnegative(total)
            stats[2] = max(stats[2], nonnegative(maximum))
    return work, times, counts, tasks, checkpoints


def report_sprite_pages(lane, stats):
    calls = stats['sprite_calls']
    pages = {field: stats[f'sprite_{field}'] for field in SPRITE_PAGE_TOTALS}
    rates = '  '.join(f'{field}={pages[field] / calls:.3f}' if calls else f'{field}=n/a'
                      for field in SPRITE_PAGE_COUNTS)
    reuse = f'{pages["recycled"] / pages["copied"]:.1%}' if pages['copied'] else 'n/a'
    equality = f'{pages["unchanged"] / pages["candidates"]:.1%}' if pages['candidates'] else 'n/a'
    chunk = f'{pages["first_chunk_sum"] / pages["sampled"]:.3f}' if pages['sampled'] else 'n/a'
    print(f'  {lane} sprite pages (per call, {calls} sampled calls): {rates}')
    print(f'    reuse (recycled/copied)={reuse}  equality (unchanged/candidates)={equality}  '
          f'average sampled chunk (zero-based 64-byte index)={chunk}')


def report(archive, expected_rounds=None):
    seats = ('host', 'guest')
    try:
        logs = [read_seat(Path(archive), seat) for seat in seats]
    except (zipfile.BadZipFile, EOFError) as error:
        raise ValueError(f'Invalid profile archive {archive}: {error}') from error
    if expected_rounds is None:
        expected_rounds = max((n for windows, started in logs for n in windows.keys() | started.keys()), default=0)
    if expected_rounds <= 0:
        raise ValueError('No replay profile data (empty recording)')

    summaries = []
    for seat, (rounds, expected) in zip(seats, logs):
        for number in range(1, expected_rounds + 1):
            label = f'{seat} round {number}'
            if not rounds.get(number):
                raise ValueError(f'{label}: missing replay profile data')
            try:
                work, times, counts, tasks, checkpoints = summarize(rounds[number])
            except (KeyError, TypeError, ValueError) as error:
                raise ValueError(f'{label}: invalid replay profile window: {error}') from error
            if not work['polls']:
                raise ValueError(f'{label}: empty replay profile data (zero polls)')
            if work != expected.get(number):
                raise ValueError(f'{label}: profile totals differ from gameplay events: '
                                 f'{dict(work)} vs {dict(expected.get(number, {}))}')
            summaries.append((label, work, times, counts, tasks, checkpoints))

    units = dict(polls='poll', forward_ticks='forward tick', corrections='correction',
                 corrected_ticks='corrected tick')
    for label, work, times, counts, tasks, checkpoints in summaries:
        print(f'{label}: ' + ', '.join(f'{work[key]} {key}' for key in RATES))
        for key, names in RATES.items():
            rates = '  '.join(f'{name}={times[name] / work[key] / 1e6:.3f}' if work[key]
                              else f'{name}=n/a' for name in names)
            print(f'  ms/{units[key]}: {rates}')
        for lane, stats in checkpoints.items():
            calls = stats['calls']
            rates = '  '.join(f'{name}={stats[name] / calls / 1e6:.3f}' if calls
                              else f'{name}=n/a' for name in COMPONENTS)
            print(f'  {lane} components (ms/checkpoint, {calls} sampled): {rates}')
            if 'animation_calls' in stats:
                calls = stats['animation_calls']
                rates = '  '.join(f'{phase}={stats[phase] / calls / 1e6:.3f}' if calls
                                  else f'{phase}=n/a' for phase in ANIMATION_PHASES)
                print(f'  {lane} animation phases (ms/checkpoint, {calls} sampled): {rates}')
            if 'sprite_calls' in stats:
                report_sprite_pages(lane, stats)
            if 'sprite_sample_bytes_total' in stats:
                total = stats['sprite_sample_bytes_total']
                # Changed byte totals already include the exact lengths of partial chunks.
                rates = '  '.join(
                    f'{size} B={(total - stats[f"sprite_sample_bytes_changed_{size}"]) / total:.1%}'
                    if total else f'{size} B=n/a' for size in SPRITE_CHUNK_SIZES
                )
                print(f'  {lane} avoidable sampled copy bytes ({total} sampled bytes): {rates}')
        print('  inclusive: ' + '; '.join(f'{name}={counts[name]} calls, {times[name] / 1e6:.3f} ms'
                                           for name in ALLOC))
        for lane in ('forward', 'resim'):
            queries = counts[f'{lane}_queries']
            cached = counts[f'{lane}_cached']
            if queries:
                print(f'  {lane} scope: {queries} polygon queries, {cached / queries:.1%} cached geometry')
        priorities = defaultdict(list)
        for (priority, occurrence), stats in sorted(tasks.items()):
            priorities[priority].append((occurrence, *stats))
        print('  resim tasks (top 5 priorities):' if tasks else '  resim tasks: none')
        for priority in sorted(priorities, key=lambda p: (-sum(t[2] for t in priorities[p]), p))[:5]:
            for occurrence, calls, total, maximum in priorities[priority]:
                print(f'    priority {priority} occurrence {occurrence}: {calls} calls, '
                      f'{total / 1e6:.3f} ms total, {maximum / 1e6:.3f} ms max, '
                      f'{total / max(1, times["resim"]):.1%} of resim')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path, help='combined host/guest ZIP')
    args = parser.parse_args()
    if args.archive.suffix != '.zip':
        parser.error('expected a combined host/guest ZIP')
    try:
        report(args.archive)
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')
