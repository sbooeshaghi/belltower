#!/usr/bin/env python3
"""Check a running local viewer with frozen real Codex/Claude task packages.

Only sends to 127.0.0.1. Replaces the viewer's in-memory task, restoring Codex
at the end. --packages is recorder_portable_acceptance.py's output directory.
"""
import argparse
import hashlib
import json
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import urlsplit, quote
from urllib.request import Request, urlopen


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--url', default='http://127.0.0.1:8787')
    parser.add_argument('--packages', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    args = parser.parse_args()
    parts = urlsplit(args.url)
    assert parts.scheme == 'http' and parts.hostname == '127.0.0.1' and not parts.username
    base = args.url.rstrip('/')

    def request(path, data=None):
        headers = {'Content-Type': 'application/octet-stream', 'X-Bt-Viewer': '1'} if data is not None else {}
        with urlopen(Request(base + path, data=data, headers=headers), timeout=120) as response:
            return response.read()

    results = []
    for harness in ['codex', 'claude']:
        folder = args.packages / harness
        loaded = json.loads(request('/api/task', (folder / 'task.bttrace').read_bytes()))
        document = loaded['document']
        snapshot = loaded['verification']['snapshot_hash']
        members = []
        for member in document['task']['members']:
            session = member['session_id']
            url = f'/api/tasks/{quote(snapshot)}/sessions/{session}/raw'
            expected = (folder / f'{session}.jsonl').read_bytes()
            actual = request(url + '?download=true')
            assert actual == expected
            assert 'sha256:' + hashlib.sha256(actual).hexdigest() == member['source_hash']
            events = next(s for s in document['sessions'] if s['session_id'] == session)['events']
            for e in events:
                start, end = e['entry']['start'], e['entry']['end']
                assert request(url + f'?start={start}&end={end}') == expected[start:end]
            members.append({'session': session, 'bytes': len(actual), 'event_ranges_checked': len(events)})
        # A bad upload must not discard the successfully verified task.
        try:
            request('/api/task', b'not a trace archive')
            raise AssertionError('Corrupt upload accepted')
        except HTTPError as error:
            assert error.code == 422
        assert json.loads(request('/api/task')) == loaded
        results.append({'harness': harness, 'snapshot': snapshot, 'members': members,
                        'corrupt_upload_preserved_task': True})
    partial = next((args.packages / 'codex').glob('*-partial.bttrace'))
    loaded = json.loads(request('/api/task', partial.read_bytes()))
    assert any(s['health']['incomplete_tail'] for s in loaded['document']['sessions'])
    request('/api/task', (args.packages / 'codex/task.bttrace').read_bytes())
    args.out.write_text(json.dumps({'tasks': results, 'partial_snapshot_checked': str(partial)}, indent=2) + '\n')
    print(json.dumps({'sessions': sum(len(r['members']) for r in results),
                      'event_ranges_checked': sum(m['event_ranges_checked'] for r in results for m in r['members']),
                      'raw_bytes_equal': True, 'partial_snapshot_checked': True}, indent=2))


if __name__ == '__main__':
    main()
