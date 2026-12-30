from contextlib import redirect_stdout
import gzip
from io import StringIO
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch
import zipfile

SCRIPTS = Path(__file__).resolve().parents[1] / 'scripts'
profile = runpy.run_path(str(SCRIPTS / 'profile-trial.py'))
trial = runpy.run_path(str(SCRIPTS / 'replay-trial.py'))


def window(polls=10, forward=5, corrected=4, corrections=2, *, ms=10, tasks=()):
    alloc = profile['ALLOC']
    names = [name for group in profile['RATES'].values() for name in group]
    return dict(event='replay_profile', round=1, polls=polls, forward_ticks=forward,
                corrected_ticks=corrected, corrections=corrections,
                times_ns=dict.fromkeys([*names, *alloc], ms * 1_000_000),
                counts=dict(dict.fromkeys(alloc, polls), forward_queries=100, forward_cached=80,
                            resim_queries=0, resim_cached=0), tasks=tasks)


def checkpoint_sample(calls, ms, *, animation_ns=None):
    sample = dict(calls=calls, times_ns=dict.fromkeys(profile['COMPONENTS'], ms * 1_000_000))
    if animation_ns is not None:
        sample['animation_ns'] = animation_ns
    return sample


class ProfileTrial(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.archive = Path(temp.name) / 'paired.zip'

    def paired(self, host, guest):
        with zipfile.ZipFile(self.archive, 'w') as archive:
            for seat, rows in [('host', host), ('guest', guest)]:
                if rows is not None:
                    contents = '\n'.join(map(json.dumps, rows)).encode()
                    archive.writestr(f'local-match-{seat}.jsonl.gz', gzip.compress(contents))

    def test_missing_or_duplicate_window(self):
        rows = [dict(event='network_start', round=1), dict(event='network_tick'),
                dict(event='network_corrected', applied=[[0, 1]]),
                window(1, 1, 1, 1), dict(event='confirmed_knockout')]
        for partial in (rows, rows + [window(1, 1, 1, 1)]):
            self.paired(partial, partial)
            with self.assertRaisesRegex(ValueError, 'profile totals differ'):
                profile['report'](self.archive)

    def test_weighted_windows_and_task_occurrences(self):
        tasks = [[p, 0, 1, p * 1_000_000, p * 1_000_000] for p in range(1, 6)]
        tasks += [[7, 0, 2, 600000, 400000], [7, 1, 2, 3000000, 2000000]]
        common = [dict(event='network_start', round=1)] + [dict(event='network_tick')] * 11
        end = [dict(event='confirmed_knockout')]
        self.paired(common + [dict(event='network_corrected', applied=[[1, 2]] * n) for n in (2, 2, 1)]
                    + [window(10, 10, tasks=tasks),
                       window(2, 1, 1, 1, ms=2, tasks=[[7, 0, 1, 500000, 500000]])] + end,
                    common + [window(12, 11, corrected=0, corrections=0, ms=0)] + end)
        result = subprocess.run([sys.executable, SCRIPTS / 'profile-trial.py', self.archive],
                                check=True, capture_output=True, text=True).stdout
        host, guest = result.split('guest round 1:')
        for text in ('12 polls', 'capture=1.000  bridge=1.000  world=1.000  correction=1.000',
                     'forward=1.091', 'restore=4.000  verify=4.000',
                     'resim=2.400  recapture=2.400', 'forward_alloc=12 calls, 12.000 ms',
                     'resim_free=12 calls, 12.000 ms',
                     'priority 7 occurrence 0: 3 calls, 1.100 ms total, 0.500 ms max',
                     'priority 7 occurrence 1: 2 calls, 3.000 ms total, 2.000 ms max'):
            self.assertIn(text, host)
        self.assertIn('forward scope: 200 polygon queries, 80.0% cached geometry', host)
        self.assertNotIn('priority 1 occurrence', host)
        self.assertLess(host.index('priority 7 occurrence'), host.index('priority 4 occurrence'))
        self.assertIn('restore=n/a  verify=n/a', guest)
        self.assertIn('resim=n/a  recapture=n/a', guest)

    def test_checkpoint_components_are_weighted_by_sampled_lane(self):
        def profiled(capture, recapture):
            return dict(window(2, 2, 1, 1),
                        checkpoint_components=dict(capture=capture, recapture=recapture))

        common = ([dict(event='network_start', round=1)] + [dict(event='network_tick')] * 4
                  + [dict(event='network_corrected', applied=[[1, 2]])] * 2)
        end = [window(1, 0, 0, 0), dict(event='confirmed_knockout')]
        self.paired(common + [profiled(checkpoint_sample(2, 6), checkpoint_sample(1, 4)),
                              profiled(checkpoint_sample(2, 2), checkpoint_sample(1, 8))] + end,
                    common + [window(4, 4, 2, 2)] + end)
        output = StringIO()
        with redirect_stdout(output):
            profile['report'](self.archive)
        host, guest = output.getvalue().split('guest round 1:')
        self.assertIn('capture components (ms/checkpoint, 4 sampled): '
                      'core=2.000  ecl=2.000  animations=2.000  other=2.000', host)
        self.assertIn('recapture components (ms/checkpoint, 2 sampled): '
                      'core=6.000  ecl=6.000  animations=6.000  other=6.000', host)
        self.assertNotIn('animation phases', host)
        self.assertNotIn('components', guest)

    def test_animation_phases_use_only_checkpoints_with_breakdowns(self):
        def profiled(calls, capture, recapture, corrected=1):
            return dict(window(calls, calls, corrected, corrected),
                        checkpoint_components=dict(capture=capture, recapture=recapture))

        phases = dict(query=1_000_000, blocks=2_000_000, walk=3_000_000,
                      effects=4_000_000, background=5_000_000, meshes=6_000_000, setup=7_000_000)
        start = [dict(event='network_start', round=1)]
        ticks = [dict(event='network_tick')] * 6
        corrections = [dict(event='network_corrected', applied=[[1, 2]])] * 3
        end = [window(1, 0, 0, 0), dict(event='confirmed_knockout')]
        self.paired(
            start + ticks + corrections + [
                profiled(1, checkpoint_sample(1, 28, animation_ns=phases), checkpoint_sample(1, 4)),
                profiled(2, checkpoint_sample(2, 140, animation_ns={k: v * 5 for k, v in phases.items()}),
                         checkpoint_sample(1, 28, animation_ns=phases)),
                profiled(3, checkpoint_sample(3, 6), checkpoint_sample(1, 8)),
            ] + end,
            start + ticks[:1] + [profiled(1, checkpoint_sample(1, 1),
                                          checkpoint_sample(0, 0, animation_ns=dict.fromkeys(phases, 0)),
                                          corrected=0)] + end,
        )
        output = StringIO()
        with redirect_stdout(output):
            profile['report'](self.archive)
        host, guest = output.getvalue().split('guest round 1:')
        self.assertIn('capture components (ms/checkpoint, 6 sampled): '
                      'core=29.000  ecl=29.000  animations=29.000  other=29.000', host)
        self.assertIn('  capture animation phases (ms/checkpoint, 3 sampled): '
                      'query=2.000  blocks=4.000  walk=6.000  effects=8.000  '
                      'background=10.000  meshes=12.000  setup=14.000', host)
        self.assertIn('  recapture animation phases (ms/checkpoint, 1 sampled): '
                      'query=1.000  blocks=2.000  walk=3.000  effects=4.000  '
                      'background=5.000  meshes=6.000  setup=7.000', host)
        self.assertNotIn('  capture animation phases', guest)
        self.assertIn('  recapture animation phases (ms/checkpoint, 0 sampled): '
                      'query=n/a  blocks=n/a  walk=n/a  effects=n/a  background=n/a  meshes=n/a  setup=n/a', guest)

    def test_invalid_animation_phases(self):
        phases = dict(query=0, blocks=0, walk=0, effects=0, background=0, meshes=0, setup=0)
        for breakdown, error in [
            (None, 'must be an object with keys'),
            (list(phases), 'must be an object with keys'),
            ({k: v for k, v in phases.items() if k != 'query'}, 'must be an object with keys'),
            (dict(phases, extra=0), 'must be an object with keys'),
            (dict(phases, query=True), 'query: expected a nonnegative integer'),
            (dict(phases, query=0.0), 'query: expected a nonnegative integer'),
            (dict(phases, query=-1, blocks=1), 'query: expected a nonnegative integer'),
            (dict(phases, query=1), 'must sum to times_ns.animations'),
        ]:
            with self.subTest(breakdown=breakdown):
                row = window()
                row['checkpoint_components'] = dict(
                    capture=checkpoint_sample(1, 0),
                    recapture=dict(checkpoint_sample(1, 0), animation_ns=breakdown),
                )
                with self.assertRaisesRegex(ValueError, r'recapture animation_ns.*' + error):
                    profile['summarize']([row])

    def test_sprite_pages_use_only_calls_with_totals(self):
        def profiled(calls, capture, recapture, corrected=1):
            return dict(window(calls, calls, corrected, corrected),
                        checkpoint_components=dict(capture=capture, recapture=recapture))

        first = dict(dirty=8, candidates=4, unchanged=3, copied=1, bytes=4096,
                     detached=2, recycled=1, sampled=1, first_chunk_sum=0)
        second = dict(dirty=16, candidates=12, unchanged=5, copied=7, bytes=28672,
                      detached=4, recycled=5, sampled=3, first_chunk_sum=20)
        empty = dict.fromkeys(first, 0)
        start = [dict(event='network_start', round=1)]
        ticks = [dict(event='network_tick')] * 6
        corrections = [dict(event='network_corrected', applied=[[1, 2]])] * 3
        end = [window(1, 0, 0, 0), dict(event='confirmed_knockout')]
        self.paired(
            start + ticks + corrections + [
                profiled(1, dict(checkpoint_sample(1, 4), sprite_pages=first), checkpoint_sample(1, 4)),
                profiled(3, dict(checkpoint_sample(3, 4), sprite_pages=second),
                         dict(checkpoint_sample(1, 4), sprite_pages=first)),
                profiled(2, checkpoint_sample(2, 4), checkpoint_sample(1, 4)),
            ] + end,
            start + ticks[:1] + [profiled(1, checkpoint_sample(1, 1),
                                          dict(checkpoint_sample(0, 0), sprite_pages=empty),
                                          corrected=0)] + end,
        )
        output = StringIO()
        with redirect_stdout(output):
            profile['report'](self.archive)
        host, guest = output.getvalue().split('guest round 1:')
        self.assertIn('  capture sprite pages (per call, 4 sampled calls): '
                      'dirty=6.000  candidates=4.000  unchanged=2.000  copied=2.000  bytes=8192.000  '
                      'detached=1.500  recycled=1.500  sampled=1.000\n'
                      '    reuse (recycled/copied)=75.0%  equality (unchanged/candidates)=50.0%  '
                      'average sampled chunk (zero-based 64-byte index)=5.000', host)
        self.assertIn('  recapture sprite pages (per call, 1 sampled calls): '
                      'dirty=8.000  candidates=4.000  unchanged=3.000  copied=1.000  bytes=4096.000  '
                      'detached=2.000  recycled=1.000  sampled=1.000\n'
                      '    reuse (recycled/copied)=100.0%  equality (unchanged/candidates)=75.0%  '
                      'average sampled chunk (zero-based 64-byte index)=0.000', host)
        self.assertNotIn('  capture sprite pages', guest)
        self.assertIn('  recapture sprite pages (per call, 0 sampled calls): '
                      'dirty=n/a  candidates=n/a  unchanged=n/a  copied=n/a  bytes=n/a  '
                      'detached=n/a  recycled=n/a  sampled=n/a\n'
                      '    reuse (recycled/copied)=n/a  equality (unchanged/candidates)=n/a  '
                      'average sampled chunk (zero-based 64-byte index)=n/a', guest)

    def test_invalid_sprite_page_totals(self):
        totals = dict(dirty=0, candidates=0, unchanged=0, copied=0, bytes=0,
                      detached=0, recycled=0, sampled=0, first_chunk_sum=0)
        for pages, error in [
            (None, ' must be an object with keys'),
            (list(totals), ' must be an object with keys'),
            ({k: v for k, v in totals.items() if k != 'sampled'}, ' must be an object with keys'),
            (dict(totals, extra=0), ' must be an object with keys'),
            (dict(totals, dirty=True), r'\.dirty: expected a nonnegative integer'),
            (dict(totals, bytes=0.0), r'\.bytes: expected a nonnegative integer'),
            (dict(totals, first_chunk_sum=-1), r'\.first_chunk_sum: expected a nonnegative integer'),
        ]:
            with self.subTest(pages=pages):
                row = window()
                row['checkpoint_components'] = dict(
                    capture=checkpoint_sample(1, 0),
                    recapture=dict(checkpoint_sample(1, 0), sprite_pages=pages),
                )
                with self.assertRaisesRegex(ValueError, 'recapture sprite_pages' + error):
                    profile['summarize']([row])

    def test_sprite_sample_bytes_are_weighted_by_sampled_bytes(self):
        def profiled(capture, recapture, corrected=1):
            return dict(window(1, 1, corrected, corrected),
                        checkpoint_components=dict(capture=capture, recapture=recapture))

        first = dict(total=2050, changed_512=514, changed_1024=1026, changed_2048=2050)
        second = dict(total=6146, changed_512=1024, changed_1024=2048, changed_2048=4096)
        empty = dict.fromkeys(first, 0)
        pages = dict(dirty=1, candidates=1, unchanged=0, copied=1, bytes=4096,
                     detached=1, recycled=0, sampled=1, first_chunk_sum=0)
        legacy = dict(checkpoint_sample(1, 0), sprite_pages=pages)
        start = [dict(event='network_start', round=1)]
        tick = [dict(event='network_tick')]
        correction = [dict(event='network_corrected', applied=[[1, 2]])]
        end = [window(1, 0, 0, 0), dict(event='confirmed_knockout')]
        self.paired(
            start + tick * 3 + correction * 3 + [
                profiled(dict(legacy, sprite_sample_bytes=first), legacy),
                profiled(dict(checkpoint_sample(1, 0), sprite_sample_bytes=second),
                         dict(legacy, sprite_sample_bytes=first)),
                profiled(legacy, legacy),
            ] + end,
            start + tick + [profiled(legacy, dict(checkpoint_sample(0, 0), sprite_sample_bytes=empty),
                                     corrected=0)] + end,
        )
        output = StringIO()
        with redirect_stdout(output):
            profile['report'](self.archive)
        host, guest = output.getvalue().split('guest round 1:')
        self.assertIn('  capture avoidable sampled copy bytes (8196 sampled bytes): '
                      '512 B=81.2%  1024 B=62.5%  2048 B=25.0%', host)
        self.assertIn('  recapture avoidable sampled copy bytes (2050 sampled bytes): '
                      '512 B=74.9%  1024 B=50.0%  2048 B=0.0%', host)
        self.assertNotIn('  capture avoidable sampled copy bytes', guest)
        self.assertIn('  recapture avoidable sampled copy bytes (0 sampled bytes): '
                      '512 B=n/a  1024 B=n/a  2048 B=n/a', guest)

    def test_invalid_sprite_sample_bytes(self):
        totals = dict(total=10, changed_512=0, changed_1024=0, changed_2048=0)
        for sampled, error in [
            (None, ' must be an object with keys'),
            (list(totals), ' must be an object with keys'),
            ({k: v for k, v in totals.items() if k != 'total'}, ' must be an object with keys'),
            (dict(totals, extra=0), ' must be an object with keys'),
            (dict(totals, total=True), r'\.total: expected a nonnegative integer'),
            (dict(totals, changed_512=0.0), r'\.changed_512: expected a nonnegative integer'),
            (dict(totals, changed_1024=-1), r'\.changed_1024: expected a nonnegative integer'),
            (dict(totals, changed_2048=11), r'\.changed_2048: must not exceed total'),
        ]:
            with self.subTest(sampled=sampled):
                row = dict(window(), checkpoint_components=dict(
                    capture=checkpoint_sample(1, 0),
                    recapture=dict(checkpoint_sample(1, 0), sprite_sample_bytes=sampled),
                ))
                with self.assertRaisesRegex(ValueError, 'recapture sprite_sample_bytes' + error):
                    profile['summarize']([row])

    def test_invalid_profiles(self):
        def complete(n):
            return [dict(event='network_start', round=n), dict(event='network_tick'),
                    dict(window(2, 1, 0, 0), round=n), dict(event='confirmed_knockout')]

        for host, guest, expected, error in [
            ([window()], None, 1, 'one guest diagnostic log'),
            (complete(1) + complete(2), complete(1), 2, 'guest round 2: missing'),
            (complete(1) + [dict(event='network_start', round=2)], complete(1), None, 'host round 2: missing'),
            (complete(1)[:-1], complete(1), 1, 'incomplete profiled round'),
            ([], [], None, 'No replay profile data'),
            ([window(polls=0)], [window()], 1, 'zero polls'),
            ([dict(window(), tasks=[[1]])], [window()], 1, 'invalid replay profile window'),
            ([window()], [window(), dict(event='replay_uncapped')], 1, 'guest.*uncapped'),
        ]:
            with self.subTest(error=error):
                self.paired(host, guest)
                with self.assertRaisesRegex(ValueError, error):
                    profile['report'](self.archive, expected_rounds=expected)

    def test_environment_and_cli_guards(self):
        with patch.dict(os.environ, {'prismarine_replay_profile': '0',
                                     'PRISMARINE_REPLAY_NO_LATENCY': '1',
                                     'PRISMARINE_REPLAY_UNCAPPED': '1', 'KEEP': 'yes'}, clear=True):
            self.assertEqual(trial['replay_env'](), {'KEEP': 'yes'})
            self.assertEqual(trial['replay_env'](profile=True),
                             {'KEEP': 'yes', 'PRISMARINE_REPLAY_PROFILE': '1'})
            env = trial['replay_env'](profile=True, no_added_latency=True)
            self.assertEqual(env['PRISMARINE_REPLAY_NO_LATENCY'], '1')
            with self.assertRaisesRegex(ValueError, 'requires --profile'):
                trial['replay_env'](no_added_latency=True)
        for args, error in [([], 'requires --game'), (['--uncapped', '--game', '.'], 'cannot be combined')]:
            result = subprocess.run([sys.executable, SCRIPTS / 'replay-trial.py', 'host', 'guest',
                                     '--profile', *args], capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn(error, result.stderr)

    def test_run_verifies_before_reporting(self):
        calls = Mock()
        calls.build.return_value = self.archive.parent
        calls.archive_path.return_value = self.archive
        calls.load.return_value = {'report': calls.report}
        with patch.dict(trial['run'].__globals__, build=calls.build, launch=calls.launch,
                        archive_path=calls.archive_path, verify={'verify': calls.verify},
                        runpy=Mock(run_path=calls.load)), redirect_stdout(StringIO()):
            trial['run'](Path('unused'), [], [{}, {}], profile=True)
        self.assertNotIn('PRISMARINE_REPLAY_PROFILE', calls.build.call_args.kwargs['env'])
        self.assertEqual(calls.launch.call_args.args[5]['PRISMARINE_REPLAY_PROFILE'], '1')
        self.assertEqual([call[0] for call in calls.mock_calls][-3:], ['verify', 'load', 'report'])
        calls.report.assert_called_once_with(self.archive, expected_rounds=2)
