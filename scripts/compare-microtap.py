"""Compare directional prediction on verified archived human trial pairs, offline."""
import argparse
from collections import Counter, deque
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import runpy

triage = runpy.run_path(str(Path(__file__).with_name('triage-versus.py')))
verify = triage['verify']

# Logged native masks, not the rollback crate's normalized Buttons layout.
DIRECTIONS = 0xf0
EARLY, REFERENCE = 2, 3
# (maximum directional run length, proactively repair speculative suffix)
POLICIES = {'repeat': (0, False), 'tap-3': (EARLY, False),
            'reference': (REFERENCE, False), 'reference-rebase': (REFERENCE, True)}
ROLES = ('host', 'guest')
ENDS = ('network_complete', *verify['ROUND_RESULTS'])


class History:
    def __init__(self):
        self.word = self.count = self.run = 0
        self.runs = deque(maxlen=3)

    def confirm(self, word):
        direction = word & DIRECTIONS
        if direction == self.word & DIRECTIONS:
            self.run += 1
        else:
            if self.word & DIRECTIONS:
                self.runs.append((self.count - self.run, self.run))
            self.run = 1
        self.count += 1
        self.word = word

    def release_frame(self, limit):
        if not (limit and self.word & DIRECTIONS and self.run <= limit and len(self.runs) == 3):
            return None
        if any(length > limit for _, length in self.runs):
            return None
        if limit == REFERENCE:
            # Eagler 96fcf307 rollback-session.mjs:16–45. Retaining long
            # runs as blockers is equivalent to clearing the tap history.
            recent = self.count - 1 - self.runs[0][0] < 32
        else:
            # Keep the original earlier rule's completed-run end cutoff.
            recent = all(self.count - (start + length) <= 30 for start, length in self.runs)
        return self.count - self.run + limit if recent else None


def predict(word, release, frame):
    return word & ~DIRECTIONS if release is not None and frame >= release else word


class Model:
    def __init__(self, limit, rebase=False):
        self.limit = limit
        self.rebase = rebase
        self.plan = (0, None)
        self.pending = deque()
        self.wrong = 0
        self.depths = Counter()
        self.rebases = Counter()

    def reconcile(self, history, index, words):
        first = None
        for frame, word in enumerate(words, history.count):
            if self.pending.popleft() != word:
                first = frame if first is None else first
                self.wrong += frame < index - 1
        return index - first if first is not None else 0

    def dispatch(self, history, index, depth):
        plan = (history.word, history.release_frame(self.limit))
        # Eagler 96fcf307 rollback-session.mjs:65–77. A confirmed mismatch
        # already starts earlier than any suffix rebase, so coalesce both.
        # Compact batches expose no received inputs beyond the prefix.
        if self.rebase and plan != self.plan and not depth:
            for frame, old in enumerate(self.pending, history.count):
                if old != predict(*plan, frame):
                    depth = index - frame
                    self.rebases[depth] += 1
                    break
        self.plan = plan
        if depth:
            first = max(history.count, index - depth)
            for frame in range(first, index):
                self.pending[frame - history.count] = predict(*plan, frame)
        self.pending.append(predict(*plan, index))
        if depth >= 2:
            self.depths[depth] += 1

    def result(self):
        result = dict(wrong=self.wrong, **work(self.depths))
        if self.rebase:
            result['rebase_only'] = work(self.rebases)
        return result


def work(depths):
    return dict(passes=sum(depths.values()), ticks=sum(d*n for d, n in depths.items()),
                max_depth=max(depths, default=0), depths=dict(depths))


class Round:
    def __init__(self, seat, row):
        if row.get('human_p1') is not True or row['initial'].get('inputs') != [0, 0]:
            raise ValueError('Expected human trial with neutral starting inputs')
        self.number = row.get('round', 1)
        self.picks = row.get('picks')
        self.delay = row['delay']
        self.seat = seat
        self.history = History()
        self.models = {name: Model(*policy) for name, policy in POLICIES.items()}
        self.actual = Counter()
        self.terminal = Counter()
        self.pending_passes = []
        self.polls = self.scored = self.ambiguous = self.terminal_words = self.misses = 0
        self.first_miss = None

    def observe(self, row):
        event = row['event']
        if event == 'network_corrected':
            depth = len(row['applied'])
            if not depth:
                raise ValueError('Empty correction pass')
            self.pending_passes.append(depth)
        elif event in ENDS:
            self.terminal.update(self.pending_passes)
            self.actual.update(self.pending_passes)
            self.terminal_words = len(row['worlds'])
        elif event == 'network_tick':
            self.poll(row)

    def poll(self, row):
        index = row['index']
        words = [w['inputs'][1 - self.seat] for w in row['worlds']]
        before = self.history.count
        if index != self.polls or before + len(words) > index:
            raise ValueError('Not a regular compact confirmation schedule')
        # Generalize triage-versus Pressure's repeat-last model: compact
        # worlds reveal prior confirmations, not exact arrival for depth 1.
        # Assume availability at the logged batch for *all* policies; run
        # inferred depth 1 internally but exclude it from comparison metrics.
        ambiguous = bool(words and before + len(words) == index)
        self.ambiguous += ambiguous
        self.scored += len(words) - ambiguous
        depths = {name: model.reconcile(self.history, index, words) for name, model in self.models.items()}
        observed = row['depths'][self.seat]
        repeat = depths['repeat'] if depths['repeat'] >= 2 else 0
        deep_passes = [d for d in self.pending_passes if d >= 2]
        if (repeat != (observed if observed >= 2 else 0)
                or deep_passes != ([repeat] if repeat else [])
                or sum(self.pending_passes) != observed):
            self.misses += 1
            if self.first_miss is None:
                self.first_miss = dict(index=index, repeat=repeat, logged=observed, applied=self.pending_passes.copy())
        self.actual.update(self.pending_passes)
        self.pending_passes.clear()
        for word in words:
            self.history.confirm(word)
        for name, model in self.models.items():
            model.dispatch(self.history, index, depths[name])
        self.polls += 1

    def result(self):
        return dict(round=self.number, picks=self.picks, delay=self.delay, polls=self.polls,
                    scored=self.scored, ambiguous=self.ambiguous, terminal_words=self.terminal_words,
                    control_misses=self.misses, first_miss=self.first_miss,
                    actual=work(self.actual), terminal=work(self.terminal),
                    policies={name: model.result() for name, model in self.models.items()})


class Capture:
    def __init__(self, seat):
        self.seat = seat
        self.rounds = []
        self.current = None
        self.session_id = None

    def observe(self, row):
        event = row['event']
        if event == 'trial_log':
            self.session_id = row['session_id']
            if row.get('launcher_error'):
                raise ValueError('Trial has a launcher error')
        elif event == 'network_start':
            self.current = Round(self.seat, row)
        elif self.current is not None:
            self.current.observe(row)
            if event in ENDS:
                self.rounds.append(self.current.result())
                self.current = None


def compare_pair(host, guest):
    captures = [Capture(seat) for seat in range(2)]
    # The verifier compares confirmed states, delayed inputs and round results.
    # Use its observer so verification and the schedule use the same reads.
    with redirect_stdout(StringIO()):
        keys = [verify['match_id'](path, role) for path, role in zip((host, guest), ROLES)]
        if not keys[0] or keys[0] != keys[1]:
            raise ValueError('Missing or different match IDs')
        meta = [triage['session'](path, keys[0]) for path in (host, guest)]
        if not meta[0].get('build') or meta[0] != meta[1]:
            raise ValueError('Missing build or different build/adapter metadata')
        verify['verify_match'](*(verify['rounds'](path, c.seat, observe=c.observe)
                                 for path, c in zip((host, guest), captures)))
    if not captures[0].session_id or captures[0].session_id != captures[1].session_id:
        raise ValueError('Missing or different session IDs')
    for role, c in zip(ROLES, captures):
        for r in c.rounds:
            if r['control_misses']:
                raise ValueError(f"{keys[0]} {role} R{r['round']}: {r['control_misses']} control misses; "
                                 f"first {r['first_miss']}")
    return dict(match_id=keys[0], session_id=captures[0].session_id, **meta[0],
                seats={role: c.rounds for role, c in zip(ROLES, captures)})


def totals(rounds):
    result = {key: sum(r[key] for r in rounds) for key in
              ('polls', 'scored', 'ambiguous', 'terminal_words', 'control_misses')}
    for label in ('actual', 'terminal', *POLICIES):
        rows = [r[label] if label in ('actual', 'terminal') else r['policies'][label] for r in rounds]
        depths = Counter()
        for row in rows:
            depths.update(row['depths'])
        result[label] = work(depths)
        if label in POLICIES:
            result[label]['wrong'] = sum(r['wrong'] for r in rows)
            result[label]['delta_ticks'] = result[label]['ticks'] - result['repeat']['ticks']
            result[label]['delta_wrong'] = result[label]['wrong'] - result['repeat']['wrong']
            if POLICIES[label][1]:
                rebases = Counter()
                for row in rows:
                    rebases.update(row['rebase_only']['depths'])
                result[label]['rebase_only'] = work(rebases)
    return result


def display(label, t):
    def metrics(r):
        return f"{r['ticks']}/{r['passes']}/{r['max_depth']}"

    print(f"  {label}: polls={t['polls']} scored={t['scored']} ambiguous={t['ambiguous']} "
          f"terminal_words={t['terminal_words']} control_misses={t['control_misses']} "
          f"actual={metrics(t['actual'])} terminal={metrics(t['terminal'])}")
    for name in POLICIES:
        r = t[name]
        depths = ','.join(f'{d}:{n}' for d, n in sorted(r['depths'].items())) or '-'
        print(f"    {name:16} wrong={r['wrong']} work={metrics(r)} depth_hist={depths}")
        if 'rebase_only' in r:
            print(f"      rebase-only work (including depth 1)={metrics(r['rebase_only'])}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pair', type=Path, nargs=2, metavar=('HOST', 'GUEST'), action='append', required=True)
    parser.add_argument('--json', action='store_true', help='include per-round metrics and depth histograms')
    args = parser.parse_args()
    matches = []
    for host, guest in args.pair:
        try:
            match = compare_pair(host, guest)
            if any(m['match_id'] == match['match_id'] for m in matches):
                raise ValueError('Duplicate match')
            match['totals'] = totals([r for rounds in match['seats'].values() for r in rounds])
            matches.append(match)
        except triage['ERRORS'] as error:
            parser.exit(1, f'{host} / {guest}: {error}\n')
    all_rounds = [r for match in matches for rounds in match['seats'].values() for r in rounds]
    if args.json:
        print(json.dumps(dict(matches=matches, totals=totals(all_rounds)), sort_keys=True))
    else:
        print('Work = replayed ticks / passes / max depth. Models score regular depths >= 2 only.')
        for match in matches:
            print(f"{match['match_id']} build={match['build']} session={match['session_id']}")
            t = match['totals']
            deltas = ' '.join(f"{name}={t[name]['delta_ticks']:+d}" for name in POLICIES if name != 'repeat')
            print(f"  pair replay deltas vs repeat ({t['repeat']['ticks']} ticks): {deltas}")
            for role, rounds in match['seats'].items():
                display(role, totals(rounds))
        display('all', totals(all_rounds))


if __name__ == '__main__':
    main()
