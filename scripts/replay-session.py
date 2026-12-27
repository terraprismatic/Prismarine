"""Replay ordered host/guest recordings in one local rematch session."""
import argparse
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import zipfile
import zlib

SCRIPTS = Path(__file__).resolve().parent
trial = runpy.run_path(str(SCRIPTS / 'replay-trial.py'))
split = runpy.run_path(str(SCRIPTS / 'split-session.py'))
verify = trial['verify']
ROLES = ('host', 'guest')


def report_memory(path, key, role):
    name = f'{key}-post-match-{role}.jsonl'
    found = False
    with zipfile.ZipFile(path) as archive:
        if name in archive.namelist():
            with archive.open(name) as log:
                for line in log:
                    if not line.endswith(b'\n'):
                        break  # The splitter preserves partial final lines.
                    row = json.loads(line)
                    if row['event'] == 'rematch_ready':
                        found = True
                        boundary = 'leave' if row['leave'] else f"next match {row['next']}"
                        print(f"  {role} rematch memory ({boundary}): "
                              f"discarded {row['discarded']} allocations / {row['discarded_bytes']} bytes; "
                              f"retained {row['retained_enemies']} enemies")
    if not found:
        print(f'  {role} rematch memory: no sample recorded')


def run(game, matches, *, uncapped):
    env = trial['replay_env'](isolated=True, uncapped=uncapped)
    env.update(PRISMARINE_REPLAY_SESSION='1', PRISMARINE_LOADING_TEST='playable',
               PRISMARINE_ENEMY_ARENA='1')
    target = trial['build'](game, env=trial['replay_env'](isolated=True))
    out = Path(tempfile.mkdtemp(dir=target, prefix='replay-session-'))
    print(f'Local replay directory {out}', flush=True)
    trial['launch'](target, out, game, matches[0]['picks'], matches, env).check_returncode()
    archive = trial['archive_path'](out)
    destination = out / 'matches'
    results = split['split_session'](archive, archive, destination)
    if len(results) != len(matches):
        raise ValueError(f'Expected {len(matches)} matches, found {len(results)}')
    for index, key, status in results:
        if not all(status.get(role) for role in ROLES):
            raise ValueError(f'Match {index} ({key}) did not complete on both seats: {status}')
        paths = [destination / f'{key}-logs-{role}.zip' for role in ROLES]
        for path, role in zip(paths, ROLES):
            with verify['open_log'](path, role) as log:
                error = json.loads(log.readline()).get('session_launcher_error')
            if error:
                raise ValueError(f'{role} launcher: {error}')
        print(f'Verifying session match {index}/{len(matches)}', flush=True)
        verify['verify'](*paths, None, pacing=not uncapped)
        for path, role in zip(paths, ROLES):
            report_memory(path, key, role)
    print(f'Verified {len(matches)} session matches')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archives', nargs='+', type=Path, metavar='ZIP',
                        help='archives in HOST GUEST [HOST GUEST ...] order')
    parser.add_argument('--game', type=Path, help='standalone v1.10c folder; omit to prepare only')
    parser.add_argument('--uncapped', action='store_true', help='correctness-only; omit pacing')
    args = parser.parse_args(argv)
    if len(args.archives) % 2:
        parser.error('provide complete HOST GUEST pairs')
    if args.uncapped and not args.game:
        parser.error('--uncapped requires --game')
    try:
        matches = []
        for index, (host, guest) in enumerate(zip(args.archives[::2], args.archives[1::2]), 1):
            print(f'Preparing session match {index}', flush=True)
            picks, tape = trial['prepare'](host, guest)
            matches.append(dict(picks=picks, rounds=tape))
        if args.game:
            run(args.game, matches, uncapped=args.uncapped)
        else:
            print(f'Prepared {len(matches)} session matches; no game launched')
    except (OSError, EOFError, ValueError, KeyError, TypeError, RuntimeError, zipfile.BadZipFile,
            zlib.error, subprocess.CalledProcessError) as error:
        parser.exit(1, f'{error}\n')


if __name__ == '__main__':
    main()
