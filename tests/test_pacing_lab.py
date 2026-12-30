import gzip
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from itertools import product
import json
from pathlib import Path
import runpy
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from zipfile import ZipFile

from test_triage_versus import KEY, rows

ROOT = Path(__file__).resolve().parents[1]
main = runpy.run_path(str(ROOT / 'scripts/pacing-lab.py'))['main']


class PacingLab(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.combined = self.archive('combined.zip', [rows(0), rows(1)])
        runner = patch('subprocess.run', side_effect=self.result)
        self.run_mock = runner.start()
        self.addCleanup(runner.stop)

    def archive(self, name, peers, *, key=KEY, build='example', adapter='a'):
        path = self.folder / name
        with ZipFile(path, 'w') as archive:
            archive.writestr(f'{key}-session.txt', f'Prismarine build {build}\nAdapter {adapter * 64}')
            for peer in peers:
                peer[0]['match_id'] = key
                role = peer[0]['role']
                text = ''.join(json.dumps(row) + '\n' for row in peer)
                archive.writestr(f'{key}-match-{role}.jsonl.gz', gzip.compress(text.encode()))
        return path

    def result(self, command, *, cwd, input, capture_output, text, encoding):
        self.assertEqual(command, ['cargo', 'run', '--quiet', '--locked', '--offline',
                                   '--release', '--example', 'pacing_lab'])
        self.assertEqual(cwd, ROOT)
        self.assertTrue(capture_output and text)
        self.request = json.loads(input)
        results = []
        for r, scenario, policy, delay in product(*(self.request[k] for k in
                                                    ('rounds', 'scenarios', 'policies', 'delays'))):
            frames = len(r['inputs'])
            peer = dict(corrections=0, replayed=0, peak_depth=0, wait_ms=0, pace_ms=1, verified=frames,
                        mean_input_ms=0, peak_input_ms=0, mean_queue_ms=0, peak_queue_ms=0,
                        confirmed_dispatches=0, discounted=0)
            if self.request.get('catch_up'):
                peer['catch_up'] = dict(advances=0, peak_streak=0, peak_pending=0, recovered=0,
                                        peak_recovery_ms=0, shortened_ms=0)
            results.append(dict(round=r['round'], scenario=scenario, policy=policy, delay=delay,
                                frames=frames, hz=60, mean_lead=-0.5, peak_lead=2,
                                peers=[peer, dict(peer)]))
        return subprocess.CompletedProcess(command, 0, json.dumps(results), '')

    def invoke(self, *flags, host=None, guest=None, error=None, status=1):
        out, err = StringIO(), StringIO()
        argv = [str(host or self.combined), str(guest or self.combined), *flags]
        with redirect_stdout(out), redirect_stderr(err):
            if error is None:
                main(argv)
            else:
                with self.assertRaises(SystemExit) as raised:
                    main(argv)
                self.assertEqual(raised.exception.code, status)
                self.assertIn(error, err.getvalue())
                self.assertEqual(out.getvalue(), '')
        return out.getvalue()

    def test_combined_archive_exports_raw_submissions_and_clean_json(self):
        report = json.loads(self.invoke('--json'))
        self.assertEqual((report['match_id'], report['build'], report['realtime']), (KEY, 'example', False))
        self.assertEqual(self.request['rounds'], [{'round': 1, 'inputs': [[1, 2]]}])
        self.assertEqual(self.request['delays'], [0, 1, 2])
        self.assertEqual(self.request['correction_cost'], 'baseline')
        self.assertEqual(report['correction_cost'], 'baseline')
        self.assertEqual(self.request['scenarios'], ['equal', 'slow-host', 'slow-guest', 'burst', 'asymmetric', 'reverse'])
        self.assertEqual(self.request['policies'], ['free', 'budget', 'trim'])
        self.assertEqual(len(report['results']), 54)
        self.run_mock.assert_called_once()

    def test_input_queue_is_bounded_and_defaults_to_coupled(self):
        self.assertEqual(json.loads(self.invoke('--json'))['input_queue'], 0)
        report = json.loads(self.invoke('--json', '--input-queue', '2'))
        self.assertEqual(self.request['input_queue'], 2)
        self.assertEqual(report['input_queue'], 2)
        self.invoke('--input-queue', '5', error='invalid choice', status=2)

    def test_catch_up_is_opt_in_virtual_and_excludes_permanent_queue(self):
        self.assertNotIn('catch_up', json.loads(self.invoke('--json')))
        self.assertNotIn('catch_up', self.request)
        report = json.loads(self.invoke('--json', '--catch-up', '1'))
        self.assertEqual(self.request['catch_up'], 1)
        self.assertEqual(report['catch_up'], 1)
        self.assertEqual(report['results'][0]['peers'][0]['catch_up']['advances'], 0)
        self.assertIn('no presentation savings modeled', self.invoke('--catch-up', '1'))
        self.run_mock.reset_mock()
        self.invoke('--catch-up', '4', error='invalid choice', status=2)
        self.invoke('--catch-up', '1', '--realtime', error='requires virtual mode', status=2)
        self.invoke('--catch-up', '1', '--input-queue', '2', error='cannot be combined', status=2)
        self.run_mock.assert_not_called()

    def test_catch_up_rejects_invalid_runner_metrics(self):
        def altered(*args, **kwargs):
            result = self.result(*args, **kwargs)
            results = json.loads(result.stdout)
            results[0]['peers'][0]['catch_up'][field] = value
            result.stdout = json.dumps(results)
            return result

        self.run_mock.side_effect = altered
        for field, value in (('peak_streak', 2), ('peak_pending', 3), ('shortened_ms', -1)):
            with self.subTest(field=field):
                self.invoke('--catch-up', '1', error=f'Invalid catch-up {field}')

    def test_confirmed_saving_is_explicit_and_bounded(self):
        self.assertIn('1000 us (hypothetical)', self.invoke('--confirmed-saving-us', '1000'))
        self.assertEqual(self.request['confirmed_saving_us'], 1000)
        self.invoke('--confirmed-saving-us', '3001', error='expected 0 to 3000', status=2)

    def test_dense_correction_cost_is_forwarded_and_reported(self):
        report = json.loads(self.invoke('--correction-cost', 'dense', '--json'))
        self.assertEqual(self.request['correction_cost'], 'dense')
        self.assertEqual(report['correction_cost'], 'dense')
        self.assertIn('Correction cost: dense', self.invoke('--correction-cost', 'dense'))

    def test_multiround_prefix_and_selection(self):
        traces = [{'inputs': [[1, 2], [3, 4]]}, {'inputs': [[5, 6], [7, 8]]}]
        with patch.dict(main.__globals__, verified_inputs=lambda *_: (KEY, None, traces)):
            self.invoke('--limit', '1', '--json')
            self.assertEqual(self.request['rounds'], [{'round': 1, 'inputs': [[1, 2]]},
                                                      {'round': 2, 'inputs': [[5, 6]]}])
            table = self.invoke('--round', '2', '--scenarios', 'reverse', '--delays', '9', '--policies', 'free')
            self.assertEqual(self.request['rounds'], [dict(round=2, inputs=traces[1]['inputs'])])
            self.assertIn('Positive mean lead = host ahead', table)
            self.assertIn('Model Hz is not actual performance', table)
            self.assertIn('-0.50', table)
            self.invoke('--round', '3', error='Round 3 not found')
        self.assertEqual(self.run_mock.call_count, 2)

    def test_realtime_constraints(self):
        bounds = ['--limit', '1200', '--round', '1', '--scenarios', 'equal', '--delays', '0']
        for flags in (bounds[:-2], bounds[2:], bounds[:2] + bounds[4:], bounds[:4] + bounds[6:],
                      bounds + ['--limit', '1201'],
                      bounds + ['--scenarios', 'equal', 'burst'], bounds + ['--delays', '0', '1']):
            with self.subTest(flags=flags):
                self.invoke('--realtime', *flags, error='--realtime requires', status=2)
        self.invoke('--realtime', *bounds, '--policies', 'current', 'free',
                    error='--realtime allows only current, budget, trim', status=2)
        self.invoke('--policies', 'current', error='virtual mode allows only free, budget, trim', status=2)
        self.run_mock.assert_not_called()
        for selected in ([], ['current'], ['budget']):
            with self.subTest(selected=selected):
                flags = ['--policies', *selected] if selected else []
                report = json.loads(self.invoke('--realtime', *bounds, *flags, '--json'))
                self.assertTrue(report['realtime'])
                expected = selected or ['current', 'budget', 'trim']
                self.assertEqual(self.request['policies'], expected)
                self.assertEqual([row['policy'] for row in report['results']], expected)
        self.assertEqual(self.run_mock.call_count, 3)

    def test_incompatible_archives(self):
        host = self.archive('host.zip', [rows(0)])
        for kwargs, error in ((dict(key='b' * 16), 'matching host and guest match IDs'),
                              (dict(build='other'), 'Mismatched session build'),
                              (dict(adapter='b'), 'Mismatched session adapter')):
            with self.subTest(kwargs=kwargs):
                guest = self.archive('guest.zip', [rows(1)], **kwargs)
                self.invoke(host=host, guest=guest, error=error)
        self.run_mock.assert_not_called()

    def test_verification_failure_prevents_runner(self):
        guest = rows(1)
        guest[3]['worlds'][0]['inputs'] = [1, 1]
        path = self.archive('bad.zip', [rows(0), guest])
        self.invoke('--limit', '1', '--json', host=path, guest=path, error='Incorrect confirmed controls')
        self.run_mock.assert_not_called()

    def test_partial_export_is_not_used(self):
        def incomplete(host, guest, export):
            export.write_text(json.dumps({'inputs': [[1, 2]]}), encoding='utf8')
            print('verification diagnostics')
            raise ValueError('Only a partial match')

        with patch('runpy.run_path', side_effect=[
                {'match_id': lambda *_: KEY, 'verify': incomplete}, {'session': lambda *_: {}}]):
            self.invoke('--json', error='Only a partial match')
        self.run_mock.assert_not_called()

    def test_invalid_runner_results(self):
        def altered(*args, **kwargs):
            result = self.result(*args, **kwargs)
            results = json.loads(result.stdout)
            if error == 'Missing pacing rows':
                results.pop()
            elif error == 'duplicate pacing row':
                results.append(results[0])
            elif error == 'Incorrect frame count':
                results[0]['frames'] = 0
            elif error == 'Invalid input times':
                results[0]['peers'][0]['mean_input_ms'] = 10
            elif error == 'Invalid confirmed dispatch counts':
                results[0]['peers'][0]['discounted'] = 1
            else:
                results[0]['peers'][1]['verified'] = 0
            result.stdout = json.dumps(results)
            return result

        self.run_mock.side_effect = altered
        for error in ('Missing pacing rows', 'duplicate pacing row', 'Incorrect frame count',
                      'Invalid input times', 'Invalid confirmed dispatch counts', 'Unverified source inputs'):
            with self.subTest(error=error):
                self.invoke('--json', error=error)


if __name__ == '__main__':
    unittest.main()
