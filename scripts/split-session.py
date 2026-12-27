"""Split paired launcher session ZIPs into standalone diagnostic match ZIPs."""
import argparse
from contextlib import ExitStack
import gzip
from hashlib import sha256
import json
from pathlib import Path
import re
from shutil import copyfileobj
from tempfile import SpooledTemporaryFile
import zipfile
import zlib


ROUND_RESULTS = ('confirmed_knockout', 'confirmed_timeout')


def valid_score(score):
    return (isinstance(score, list) and len(score) == 2
            and all(type(wins) is int and 0 <= wins <= 255 for wins in score))


def member(archive, name):
    entries = [entry for entry in archive.infolist() if entry.filename == name]
    if len(entries) != 1 or entries[0].is_dir():
        raise ValueError(f'Expected exactly one {name} in {archive.filename}')
    return entries[0]


def read_row(stream):
    line = stream.readline()
    if not line or not line.endswith(b'\n'):
        # Preserve a partial final line without treating it as match evidence.
        return line, None
    row = json.loads(line)
    if not isinstance(row, dict) or not isinstance(row.get('event'), str):
        raise ValueError('Expected a JSON object with an event in the match log')
    return line, row


class Seat:
    def __init__(self, stack, path, role):
        self.role = role
        self.archive = stack.enter_context(zipfile.ZipFile(path))
        pattern = rf'([0-9a-f]{{16}})-match-{role}\.jsonl\.gz'
        names = [entry.filename for entry in self.archive.infolist()
                 if re.fullmatch(pattern, entry.filename)]
        if len(names) != 1:
            raise ValueError(f'Expected exactly one launcher {role} log in {path}')
        self.session_id = re.fullmatch(pattern, names[0])[1]
        raw = stack.enter_context(self.archive.open(member(self.archive, names[0])))
        self.stream = stack.enter_context(gzip.GzipFile(fileobj=raw))
        _, self.header = read_row(self.stream)
        if (not self.header or self.header['event'] != 'trial_log'
                or self.header.get('role') != role
                or self.header.get('match_id') != self.session_id):
            raise ValueError(f'Invalid {role} trial_log header in {path}')
        self.session = member(self.archive, f'{self.session_id}-session.txt')
        self.pending = read_row(self.stream)
        if self.pending[1] and self.pending[1]['event'] == 'match_begin':
            raise ValueError(f'{role}: match_begin before any match 1 records')

    def write_match(self, index, key, destination, created):
        complete = failed = match_complete = False
        last_score = previous = None
        where = f'{self.role}: match {index}'

        with SpooledTemporaryFile(max_size=1024**2) as gameplay, \
                SpooledTemporaryFile(max_size=1024**2) as aftermath:
            line, row = self.pending
            if index > 1:
                gameplay.write(line)  # The previous split validated this marker.
                line, row = read_row(self.stream)
            while line:
                event = row['event'] if row else None
                if event == 'match_begin':
                    if type(row.get('match')) is not int or row['match'] != index + 1:
                        raise ValueError(f'{self.role}: expected match_begin for match {index + 1}')
                    if not complete:
                        raise ValueError(f'{self.role}: premature match_begin before success for match {index}')
                    break

                if event == 'trial_log' or (match_complete and event == 'match_complete'):
                    raise ValueError(f'{where}: unexpected {event}')
                if complete:
                    aftermath.write(line)
                else:
                    gameplay.write(line)
                    if event in ('round_reset', 'network_start'):
                        last_score = None
                    elif event in ROUND_RESULTS:
                        last_score = row.get('score')
                    elif event == 'match_complete':
                        score = row.get('score')
                        if not valid_score(score) or not valid_score(last_score) or score != last_score:
                            raise ValueError(f'{where}: match_complete score disagrees with last confirmed outcome')
                        match_complete = True
                    elif event == 'replay_end' and row.get('result') == {'Ok': None}:
                        if (failed or previous != 'match_complete'
                                or type(row.get('match')) is not int or row['match'] != index):
                            raise ValueError(f'{where}: invalid successful replay_end')
                        complete = True
                    elif event and (event in ('replay_end', 'desync') or event.endswith('_error')):
                        failed = True
                previous = event
                line, row = read_row(self.stream)
            self.pending = line, row

            header = dict(self.header, match_id=key, session_id=self.session_id, match=index)
            if line or complete:
                error = header.pop('launcher_error', None)
                if not line and error is not None:
                    header['session_launcher_error'] = error

            path = destination / f'{key}-logs-{self.role}.zip'
            with path.open('xb') as output:
                created.append(path)
                with zipfile.ZipFile(output, 'w', compression=zipfile.ZIP_DEFLATED) as archive:
                    with self.archive.open(self.session) as source, archive.open(f'{key}-session.txt', 'w') as target:
                        copyfileobj(source, target)
                    name = f'{key}-match-{self.role}.jsonl.gz'
                    with archive.open(name, 'w', force_zip64=True) as target, \
                            gzip.GzipFile(filename='', fileobj=target, mode='wb', mtime=0) as match:
                        match.write((json.dumps(header) + '\n').encode('utf8'))
                        gameplay.seek(0)
                        copyfileobj(gameplay, match)
                    if aftermath.tell():
                        aftermath.seek(0)
                        with archive.open(f'{key}-post-match-{self.role}.jsonl', 'w', force_zip64=True) as target:
                            copyfileobj(aftermath, target)
        return complete


def split_session(host, guest, destination):
    with ExitStack() as stack:
        seats = [Seat(stack, host, 'host'), Seat(stack, guest, 'guest')]
        session_id = seats[0].session_id
        if session_id != seats[1].session_id:
            raise ValueError('Host and guest session IDs differ')
        destination.mkdir()
        created = []
        results = []
        ids = {session_id}
        try:
            index = 1
            while seats:
                key = sha256(f'prismarine-match:{session_id}:{index}'.encode('ascii')).hexdigest()[:16]
                if key in ids:
                    raise ValueError(f'Derived match ID collision for match {index}')
                ids.add(key)
                status = {seat.role: seat.write_match(index, key, destination, created) for seat in seats}
                results.append((index, key, status))
                seats = [seat for seat in seats if seat.pending[0]]
                index += 1
        except BaseException:
            for path in created:
                path.unlink()
            destination.rmdir()
            raise
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', type=Path, help='Host session ZIP')
    parser.add_argument('guest', type=Path, help='Guest session ZIP')
    parser.add_argument('output', type=Path, help='New output directory (parent must exist)')
    args = parser.parse_args()
    try:
        results = split_session(args.host, args.guest, args.output)
    except (OSError, EOFError, ValueError, RuntimeError, zipfile.BadZipFile, zlib.error) as error:
        parser.exit(1, f'{error}\n')
    for index, key, status in results:
        states = ', '.join(f'{role}: {"complete" if status[role] else "incomplete"}'
                           if role in status else f'{role}: missing' for role in ('host', 'guest'))
        print(f'Match {index}: {key} ({states})')


if __name__ == '__main__':
    main()
