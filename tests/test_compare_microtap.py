import gzip
import json
from pathlib import Path
import runpy
import tempfile
import unittest
import zipfile

microtap = runpy.run_path(str(Path(__file__).parents[1] / 'scripts/compare-microtap.py'))
History, Model, Round = (microtap[name] for name in ('History', 'Model', 'Round'))
EARLY, REFERENCE = microtap['EARLY'], microtap['REFERENCE']


def prediction(history, frame, limit):
    return microtap['predict'](history.word, history.release_frame(limit), frame)


class Prediction(unittest.TestCase):
    def history(self, words):
        history = History()
        for word in words:
            history.confirm(word)
        return history

    def test_third_direction_tick_and_non_direction_bits(self):
        for buttons in range(16):
            with self.subTest(buttons=buttons):
                history = self.history([0x10, 0, 0x20, 0x20 | buttons, 0x40, 0, 0x90 | buttons])
                n = history.count
                self.assertEqual(prediction(history, n, EARLY), 0x90 | buttons)
                self.assertEqual(prediction(history, n + 1, EARLY), buttons)
                self.assertEqual(prediction(history, n + 1, 0), 0x90 | buttons)
                history.confirm(0x90 | buttons)
                self.assertEqual(prediction(history, n + 1, EARLY), buttons)
                history.confirm(0x90 | buttons)
                self.assertEqual(prediction(history, n + 2, EARLY), 0x90 | buttons)

    def test_early_retains_completed_run_end_cutoff(self):
        for gap, released in ((27, True), (28, False)):
            history = self.history([0x10] + [0]*gap + [0x20, 0x40, 0x90])
            self.assertEqual(history.release_frame(EARLY) is not None, released)

    def reference_history(self, age=9):
        return self.history([0x10, 0x11, 0x12] + [0x20]*3 + [0x40]*3 + [0]*(age-9) + [0x9f])

    def test_reference_releases_at_fourth_tick_and_preserves_actions(self):
        history = self.reference_history()
        n = history.count
        self.assertEqual(prediction(history, n + 1, REFERENCE), 0x9f)
        self.assertEqual(prediction(history, n + 2, REFERENCE), 0x0f)
        self.assertIsNone(history.release_frame(EARLY))
        for _ in range(2):
            history.confirm(0x9f)
        self.assertEqual(history.release_frame(REFERENCE), n + 2)
        history.confirm(0x9f)
        self.assertIsNone(history.release_frame(REFERENCE))

    def test_reference_oldest_start_strict_boundary_and_long_run_reset(self):
        self.assertIsNotNone(self.reference_history(31).release_frame(REFERENCE))
        self.assertIsNone(self.reference_history(32).release_frame(REFERENCE))
        history = self.history([0x10]*4 + [0x20, 0x40, 0x80])
        self.assertIsNone(history.release_frame(REFERENCE))
        history.confirm(0x10)
        self.assertIsNotNone(history.release_frame(REFERENCE))
        history.confirm(0)
        self.assertIsNone(history.release_frame(REFERENCE))

    def test_reference_rebase_starts_at_first_stale_prediction(self):
        for rebase, advance in ((False, 4), (True, 4), (True, 3), (True, 2)):
            with self.subTest(rebase=rebase, advance=advance):
                history = self.reference_history(31)
                model = Model(REFERENCE, rebase)
                n = history.count
                for index in range(n, n + advance):
                    model.dispatch(history, index, 0)
                self.assertEqual(model.reconcile(history, n + advance, [0x9f]), 0)
                history.confirm(0x9f)  # The run remains short, but the oldest tap ages out.
                model.dispatch(history, n + advance, 0)
                suffix = [0x9f]*advance if rebase else [0x9f, 0x0f, 0x0f, 0x9f]
                self.assertEqual(list(model.pending), suffix)
                depth = advance - 2
                result = model.result()
                self.assertEqual(result['depths'], {2: 1} if rebase and depth == 2 else {})
                if rebase:
                    self.assertEqual(result['rebase_only']['depths'], {depth: 1} if depth else {})
                self.assertEqual(result['wrong'], 0)

    def test_reference_coalesces_rebase_with_earlier_confirmation_mismatch(self):
        history = self.reference_history(31)
        model = Model(REFERENCE, True)
        n = history.count
        for index in range(n, n + 4):
            model.dispatch(history, index, 0)
        depth = model.reconcile(history, n + 4, [0x01])
        history.confirm(0x01)
        model.dispatch(history, n + 4, depth)
        self.assertEqual(list(model.pending), [0x01]*4)
        self.assertEqual(model.result()['depths'], {4: 1})
        self.assertEqual(model.result()['rebase_only']['passes'], 0)

    def test_correct_short_release_avoids_deep_rewind(self):
        for limit, expected in ((0, 2), (EARLY, 0)):
            history = self.history([0x10, 0, 0x20, 0, 0x40, 0, 0x91])
            model = Model(limit)
            n = history.count
            for index in range(n, n + 3):
                model.dispatch(history, index, 0)
            # Keep shot held; only the direction goes neutral after two ticks.
            depth = model.reconcile(history, n + 3, [0x91, 0x01, 0x01])
            self.assertEqual(depth, expected)
            self.assertEqual(model.wrong, bool(expected))

    def test_only_mismatch_regenerates_existing_speculation(self):
        history = self.history([0x10, 0, 0x20, 0, 0x40, 0, 0x80])
        model = Model(EARLY)
        before = history.count
        for n in range(before, before + 3):
            model.dispatch(history, n, 0)
        self.assertEqual(list(model.pending), [0x80, 0, 0])
        # A confirming input agrees with the prediction. Leave the pending
        # speculative words as they were originally dispatched.
        self.assertEqual(model.reconcile(history, before + 3, [0x80]), 0)
        history.confirm(0x80)
        model.dispatch(history, before + 3, 0)
        self.assertEqual(list(model.pending), [0, 0, 0])
        # The newly confirmed direction held longer than expected; repair
        # from the first error and regenerate the remaining old suffix.
        depth = model.reconcile(history, before + 4, [0x80, 0x80])
        self.assertEqual(depth, 3)
        for _ in range(2):
            history.confirm(0x80)
        model.dispatch(history, before + 4, depth)
        self.assertEqual(list(model.pending), [0x80, 0x80])
        self.assertEqual(model.result()['wrong'], 2)
        self.assertEqual(model.result()['depths'], {3: 1})


class Schedule(unittest.TestCase):
    def test_depth_one_is_unscored_with_or_without_actual_rewind(self):
        for actual in (0, 1):
            state = Round(0, dict(human_p1=True, initial={'inputs': [0, 0]}, delay=0))
            state.observe(dict(event='network_tick', index=0, worlds=[], depths=[0, 0]))
            if actual:
                state.observe(dict(event='network_corrected', applied=[[0, 0x20]]))
            state.observe(dict(event='network_tick', index=1, worlds=[dict(inputs=[0, 0x20])],
                               depths=[actual, 0]))
            r = state.result()
            self.assertEqual((r['scored'], r['ambiguous'], r['control_misses']), (0, 1, 0))
            self.assertEqual(r['policies']['repeat']['wrong'], 0)
            self.assertEqual(r['policies']['repeat']['ticks'], 0)
            self.assertEqual(r['actual']['ticks'], actual)


KEY = '123456789abcdef0'
SESSION = 'fedcba9876543210'


class VerifiedPair(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.host, self.guest = (Path(folder.name) / f'{role}.zip' for role in ('host', 'guest'))
        self.archive(self.host, 0)
        self.archive(self.guest, 1)

    def archive(self, path, seat, *, build='test', applied=2, different=False, stopped=False):
        role = ('host', 'guest')[seat]
        rows = [dict(event='trial_log', role=role, match_id=KEY, session_id=SESSION),
                dict(event='network_start', bridge=True, seat=seat, frame=90, rules={}, human_p1=True,
                     delay=0, ticks=4, seed=[1], initial=dict(inputs=[0, 0], players=[[0]*4]*2))]
        words = [0, 0x11, 0x11, 0x11]
        worlds = [dict(frame=91+i, inputs=[0, word], players=[[0]*4]*2)
                  for i, word in enumerate(words)]
        if different:
            worlds[1]['hash'] = 'different'
        for n, batch in enumerate([[], worlds[:1], [], worlds[1:3]]):
            depth = 2 if n == 3 and seat == 0 else 0
            if depth and applied:
                rows.append(dict(event='network_corrected', applied=[[0, 0x11]] * applied))
            rows.append(dict(event='network_tick', index=n, submitted=words[n] if seat else 0,
                             depths=[depth, 0], worlds=batch))
        if seat == 0:
            rows.append(dict(event='network_corrected', applied=[[0, 0x11]]))
        rows.append(dict(event='network_complete', matched=4, worlds=worlds[3:]))
        if not stopped:
            rows.append(dict(event='replay_end', result={'Ok': None}))
        with zipfile.ZipFile(path, 'w') as archive:
            archive.writestr(f'{KEY}-session.txt', f'Prismarine build {build}')
            archive.writestr(f'{KEY}-match-{role}.jsonl.gz', gzip.compress(
                ''.join(json.dumps(row) + '\n' for row in rows).encode()))

    def test_verifies_and_counts_regular_and_terminal_separately(self):
        pair = microtap['compare_pair'](self.host, self.guest)
        self.assertEqual((pair['match_id'], pair['session_id'], pair['build']), (KEY, SESSION, 'test'))
        r, = pair['seats']['host']
        self.assertEqual(r['policies']['repeat']['depths'], {2: 1})
        self.assertEqual(r['policies']['repeat']['wrong'], 1)
        self.assertEqual((r['actual']['ticks'], r['terminal']['ticks'], r['terminal_words']), (3, 1, 1))
        self.assertEqual(pair['seats']['guest'][0]['policies']['repeat']['ticks'], 0)

    def test_control_requires_correction_records_not_just_depth_field(self):
        for applied in (0, 1, 3):
            with self.subTest(applied=applied):
                self.archive(self.host, 0, applied=applied)
                with self.assertRaisesRegex(ValueError, r'host R1: 1 control misses'):
                    microtap['compare_pair'](self.host, self.guest)

    def test_rejects_unverified_pairs(self):
        for options, error in [({'build': 'other'}, 'build/adapter'),
                               ({'different': True}, 'mismatched updates'),
                               ({'stopped': True}, 'did not finish')]:
            with self.subTest(options=options):
                self.archive(self.guest, 1, **options)
                with self.assertRaisesRegex(ValueError, error):
                    microtap['compare_pair'](self.host, self.guest)
