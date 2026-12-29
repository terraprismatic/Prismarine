import contextlib
import gzip
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch
import zipfile

cards = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'scripts/replay-cards.py'))
MATCH = '0123456789abcdef'
SEED = [1, 2, 3, 4]
PICKS = [dict(character=9, card=20), dict(character=18, card=5)]


class ReplayCardsTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        output = contextlib.redirect_stdout(io.StringIO())
        output.__enter__()
        self.addCleanup(output.__exit__, None, None, None)

    def logs(self, inputs, *, end=False, guest_inputs=None, key=MATCH, ticks=None,
             guest_hash='same', equipped=(10, 11)):
        paths = []
        players = [[p['character'], p['card'], 0, 0] for p in PICKS]
        for seat, role in enumerate(cards['ROLES']):
            path = self.root / f'{role}.jsonl'
            paths.append(path)
            masks = inputs if seat == 0 or guest_inputs is None else guest_inputs
            rows = [dict(event='trial_log', match_id=MATCH if not seat else key, role=role),
                    dict(event='network_start', seat=seat, bridge=True, frame=90, round=1,
                         score=[0, 0], seed=SEED, picks=PICKS, equipped_cards=list(equipped),
                         delay=0, rules={}, ticks=ticks, initial=dict(players=players), human_p1=False)]
            for i, pair in enumerate(masks):
                world = dict(frame=91+i, inputs=pair, players=players,
                             hash=guest_hash if seat else 'same')
                if end and i == len(masks) - 1:
                    world['combat'] = dict(lives=[1, 0], state=[0, 2])
                rows.append(dict(event='network_tick', index=i, submitted=pair[seat],
                                 worlds=[] if end else [world], depths=[0, 0]))
                if end:
                    self.assertEqual(len(masks), 1)
                    rows.append(dict(event='confirmed_knockout', matched=1, worlds=[world],
                                     round=1, winner=0, score=[1, 0], native_frame=91))
            if not end:
                rows.append(dict(event='network_error', frame=91, reason='interrupted'))
            path.write_text(''.join(json.dumps(row) + '\n' for row in rows), encoding='utf8')
        return paths

    def test_shared_finalized_only_and_dry_run_with_game(self):
        host, guest = self.logs([[1, 2], [3, 4]], guest_inputs=[[1, 2]])
        self.assertEqual(cards['prepare'](host, guest),
                         (MATCH, PICKS, dict(seed=SEED, inputs=[[1, 2]], victory=[])))
        with patch.dict(cards['trial'], build=lambda *a, **k: self.fail('dry run built')):
            self.assertEqual(cards['main']([str(host), str(guest), '--cards', '1', '2',
                                            '--game', 'not-required-for-dry-run']), 0)

    def test_wrong_match_and_disagreeing_prefix(self):
        with self.assertRaisesRegex(ValueError, 'same match ID'):
            cards['prepare'](*self.logs([[1, 2]], key='f'*16))
        with self.assertRaisesRegex(ValueError, 'conflicting finalized inputs'):
            cards['prepare'](*self.logs([[1, 2]], guest_inputs=[[0, 2]]))

    def test_invalid_card_ids_fail_before_reading_logs(self):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
            cards['main'](['unused', 'unused', '--cards', '0', '39'])
        self.assertEqual(error.exception.code, 2)

    def inspect_logs(self, paths, tape):
        archive = self.root / 'paired.zip'
        with zipfile.ZipFile(archive, 'w') as bundle:
            for role, path in zip(cards['ROLES'], paths):
                bundle.writestr(f'{MATCH}-match-{role}.jsonl.gz', gzip.compress(path.read_bytes()))
        return cards['inspect'](archive, PICKS, tape)

    def test_early_knockout_and_desync_report_lengths_and_equipment(self):
        tape = dict(seed=SEED, inputs=[[1, 2], [3, 4]])
        for guest_hash in ('same', 'different'):
            with self.subTest(guest_hash=guest_hash):
                result = self.inspect_logs(self.logs([[1, 2]], end=True, ticks=122,
                                                      guest_hash=guest_hash), tape)
                agrees = guest_hash == 'same'
                self.assertEqual(result['agreed_stop'], agrees)
                self.assertEqual(result['finalized_recorded_prefix'], int(agrees))
                self.assertEqual('error' in result, not agrees)
                for peer in result['peers'].values():
                    self.assertEqual(peer['equipped_cards'], [10, 11])
                    self.assertEqual(peer['stop'], 'confirmed_knockout')
                    self.assertEqual(peer['finalized'], 1)
                    self.assertEqual(peer['recorded_prefix_submitted'], 1)

    def test_interrupted_prefix_is_not_a_successful_stop(self):
        tape = dict(seed=SEED, inputs=[[1, 2]])
        result = self.inspect_logs(self.logs([[1, 2]], ticks=121), tape)
        self.assertEqual(result['matching_prefix'], 1)
        self.assertFalse(result['agreed_stop'])
        self.assertEqual(result['peers']['guest']['reason'], 'interrupted')


if __name__ == '__main__':
    unittest.main()
