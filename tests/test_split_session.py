import gzip
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import zipfile

import test_triage_versus as fixtures
from test_triage_versus import KEY, rows, triage

SCRIPTS = Path(__file__).resolve().parents[1] / 'scripts'


def game(seat, number):
    _, start, tick, finish, _ = rows(seat)
    picks = [dict(character=0, card=0)] * 2
    start.update(round=1, score=[0, 0], rules={'wins': 1}, picks=picks)
    finish.update(event='confirmed_knockout', round=1, winner=0, score=[1, 0])
    finish['worlds'][0]['combat'] = dict(lives=[1, 0], state=[1, 2])
    return [dict(event='selection', tick=0, state=dict(ready=[True, True], picks=picks)),
            start, tick, finish, dict(event='match_complete', score=[1, 0], detail=number),
            dict(event='replay_end', result={'Ok': None}, match=number)]


class SplitSession(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.output = self.root / 'split'
        self.paths = [self.root / f'{role}.zip' for role in ('host', 'guest')]

    def archive(self, seat, events, *, error='launcher failed'):
        header = rows(seat)[0]
        header.update(launcher_error=error, compact=True)
        path = fixtures.Triage.archive(self, self.paths[seat], [[header, *events]])
        with zipfile.ZipFile(path, 'a') as archive:
            archive.writestr('../unsafe.txt', b'not extracted')
            archive.writestr(f'{KEY}-inputs-{header["role"]}.jsonl.gz', b'not used')
        return path

    def run_script(self, name, *args):
        return subprocess.run([sys.executable, '-B', str(SCRIPTS / name), *map(str, args)],
                              capture_output=True, text=True, timeout=15)

    def split(self, output=None):
        return self.run_script('split-session.py', *self.paths, output or self.output)

    def inspect(self, path, key, role):
        with zipfile.ZipFile(path) as archive:
            log = gzip.decompress(archive.read(f'{key}-match-{role}.jsonl.gz'))
            with zipfile.ZipFile(self.paths[role == 'guest']) as source:
                self.assertEqual(archive.read(f'{key}-session.txt'), source.read(f'{KEY}-session.txt'))
            tail = f'{key}-post-match-{role}.jsonl'
            self.assertEqual(set(archive.namelist()), {f'{key}-match-{role}.jsonl.gz', f'{key}-session.txt'}
                             | ({tail} if tail in archive.namelist() else set()))
            return list(map(json.loads, log.splitlines())), (
                list(map(json.loads, archive.read(tail).splitlines())) if tail in archive.namelist() else [])

    def test_completed_pairs_and_interrupted_last(self):
        gap = dict(event='menu_error', reason='retry in menu')
        stop = dict(event='network_error', frame=92, reason='peer stopped')
        failure = dict(event='replay_end', result={'Err': 'peer stopped'})

        def begin(number):
            return dict(event='match_begin', match=number)
        for seat in (0, 1):
            self.archive(seat, [*game(seat, 1), gap, begin(2), *game(seat, 2), begin(3),
                                *game(seat, 3)[:3], stop, failure])
        originals = [path.read_bytes() for path in self.paths]
        result = self.split()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.root / 'unsafe.txt').exists())
        self.assertEqual([path.read_bytes() for path in self.paths], originals)
        keys = [line.split()[2] for line in result.stdout.splitlines()]
        self.assertEqual(len(set(keys + [KEY])), 4)
        for index, key in enumerate(keys, 1):
            self.assertRegex(key, r'^[0-9a-f]{16}$')
            pair = [self.output / f'{key}-logs-{role}.zip' for role in ('host', 'guest')]
            for seat, role in enumerate(('host', 'guest')):
                log, tail = self.inspect(pair[seat], key, role)
                header = log.pop(0)
                self.assertEqual((header['session_id'], header['match'], header['match_id']), (KEY, index, key))
                self.assertTrue(header['compact'])
                if index > 1:
                    self.assertEqual(log.pop(0), begin(index))
                if index < 3:
                    self.assertNotIn('launcher_error', header)
                    self.assertEqual(log, game(seat, index))
                    self.assertEqual(tail, [gap] if index == 1 else [])
                else:
                    self.assertEqual(header['launcher_error'], 'launcher failed')
                    self.assertEqual(log, [*game(seat, 3)[:3], stop, failure])
                    self.assertEqual(tail, [])
            verified = self.run_script('verify-versus.py', *pair, '--pacing')
            if index < 3:
                self.assertEqual(verified.returncode, 0, verified.stdout + verified.stderr)
                report = triage(*pair)
                self.assertEqual(report['category'], 'success')
                self.assertEqual(report['peers']['host']['build'], 'test')
            else:
                self.assertNotEqual(verified.returncode, 0)
        again = self.split(self.root / 'again')
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertEqual(again.stdout, result.stdout)
        self.assertNotEqual(self.split().returncode, 0)
        self.assertEqual(len(list(self.output.iterdir())), 6)

    def test_exit_error_after_final_completed_game_and_unpaired_marker(self):
        failure = dict(event='replay_end', result={'Err': 'menu exit'})
        self.archive(0, [*game(0, 1), dict(event='match_begin', match=2)])
        self.archive(1, [*game(1, 1), failure])
        result = self.split()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('guest: missing', result.stdout)
        key = result.stdout.split()[2]
        pair = [self.output / f'{key}-logs-{role}.zip' for role in ('host', 'guest')]
        log, tail = self.inspect(pair[1], key, 'guest')
        self.assertNotIn('launcher_error', log[0])
        self.assertEqual(log[0]['session_launcher_error'], 'launcher failed')
        self.assertEqual(tail, [failure])
        verified = self.run_script('verify-versus.py', *pair)
        self.assertEqual(verified.returncode, 0, verified.stdout + verified.stderr)

    def test_noncontiguous_marker_rolls_back_output(self):
        self.archive(0, game(0, 1))
        self.archive(1, [*game(1, 1), dict(event='match_begin', match=3)])
        result = self.split()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('expected match_begin for match 2', result.stderr)
        self.assertFalse(self.output.exists())

    def test_score_without_success_is_incomplete(self):
        failure = dict(event='replay_end', result={'Err': 'interrupted before success'})
        self.archive(0, [*game(0, 1)[:-1], failure])
        self.archive(1, game(1, 1)[:-1])
        result = self.split()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('host: incomplete, guest: incomplete', result.stdout)
        key = result.stdout.split()[2]
        pair = [self.output / f'{key}-logs-{role}.zip' for role in ('host', 'guest')]
        for seat, role in enumerate(('host', 'guest')):
            log, tail = self.inspect(pair[seat], key, role)
            self.assertEqual(log[0]['launcher_error'], 'launcher failed')
            self.assertEqual(log[1:], game(seat, 1)[:-1] + ([failure] if seat == 0 else []))
            self.assertEqual(tail, [])
        verified = self.run_script('verify-versus.py', *pair)
        self.assertNotEqual(verified.returncode, 0)
        self.assertIn('Game did not finish successfully', verified.stderr)

    def test_rejects_invalid_boundaries(self):
        events = game(0, 1)
        selection, start, tick, outcome, complete, end = events
        failure = dict(event='replay_end', result={'Err': 'interrupted'})
        self.archive(1, game(1, 1))
        for label, log, message in (
            ('premature begin', [*events[:-1], dict(event='match_begin', match=2)], 'premature match_begin'),
            ('wrong score', [*events[:-2], dict(complete, score=[0, 1]), end], 'score disagrees'),
            ('no confirmed outcome', [selection, start, tick, complete, end], 'score disagrees'),
            ('wrong index', [*events[:-1], dict(end, match=2)], 'invalid successful replay_end'),
            ('no match_complete', [selection, start, tick, outcome, end], 'invalid successful replay_end'),
            ('earlier failure', [failure, *events], 'invalid successful replay_end'),
            ('intervening failure', [*events[:-1], failure, end], 'invalid successful replay_end'),
            ('intervening row', [*events[:-1], dict(event='menu'), end], 'invalid successful replay_end'),
        ):
            with self.subTest(label=label):
                self.archive(0, log)
                result = self.split()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertFalse(self.output.exists())


if __name__ == '__main__':
    unittest.main()
