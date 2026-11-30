#!/usr/bin/env python3
"""Package frozen real delegated runs and recheck their independent coding oracles.

Input is the output folder from recorder_task_acceptance.py. No model calls,
uploads, original session paths or agent workspaces are needed.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shlex
import subprocess
import tempfile
import zipfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--recordings', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[1]
    binary = repo / 'target/debug/bt-record'
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    results, commands = [], []

    def run(db, *argv):
        command = [str(binary), '--db', str(db), *map(str, argv)]
        process = subprocess.run(command, capture_output=True, text=True, timeout=180)
        commands.append({'command': command, 'exit_code': process.returncode, 'stderr': process.stderr})
        (out / 'commands.json').write_text(json.dumps(commands, indent=2) + '\n')
        assert process.returncode == 0, process.stderr
        return json.loads(process.stdout)

    tasks = [json.loads(p.read_text()) for p in (repo / 'examples/evals/coding').glob('*.json')]
    for prior in json.loads((args.recordings / 'results.json').read_text()):
        harness = prior['harness']
        original = args.recordings / harness
        target = out / harness
        target.mkdir()
        task = next(t for t in tasks if t['id'].rsplit('-v', 1)[0] == prior['task_id'].rsplit('-v', 1)[0])
        checks = []
        # Re-run trusted rubrics against only the saved candidate code, with
        # positive and negative controls. Never execute commands from the trace.
        for variant in ['starter', 'reference', 'candidate']:
            with tempfile.TemporaryDirectory() as temporary:
                work = Path(temporary)
                files = {**task['files'], **task['verification_files']}
                for name in task['artifacts']:
                    if variant == 'candidate':
                        files[name] = (original / 'artifacts' / name).read_text()
                    elif variant == 'reference':
                        files[name] = (repo / 'examples/evals/coding/reference' / name).read_text()
                for name, content in files.items():
                    (work / name).parent.mkdir(parents=True, exist_ok=True)
                    (work / name).write_text(content)
                for criterion in task['rubric']:
                    check = subprocess.run(shlex.split(criterion['check']['command']), cwd=work,
                                           capture_output=True, text=True, timeout=30)
                    checks.append({'variant': variant, 'criterion': criterion['id'],
                                   'exit_code': check.returncode, 'output': check.stdout + check.stderr})
                    assert (check.returncode == 0) == (variant != 'starter'), checks[-1]
        db = target / 'source.sqlite'
        run(db, 'import', original / 'review')
        root = prior['task']['root']
        archive = target / 'task.bttrace'
        receipt = run(db, 'pack', root, '--out', archive)
        run(db, 'verify', archive, '--expected-snapshot', receipt['snapshot_hash'])
        document = run(db, 'ingest', archive)
        (target / 'task.json').write_text(json.dumps(document, indent=2) + '\n')
        assert document['task'] == prior['task']
        assert len(document['sessions']) >= 3
        with zipfile.ZipFile(archive) as package:
            assert all(n in ['manifest.json', 'task.json'] or n.startswith('evidence/') for n in package.namelist())
            assert not any(n.endswith('.html') or n.endswith('.sqlite') for n in package.namelist())
        recipient = target / 'imported.sqlite'
        run(recipient, 'import', archive)
        run(recipient, 'import', archive)
        raw_bytes = 0
        partials = []
        for member in document['task']['members']:
            session = member['session_id']
            extracted = target / (session + '.jsonl')
            run(recipient, 'extract', session, '--out', extracted)
            raw = (original / (session + '.jsonl')).read_bytes()
            assert extracted.read_bytes() == raw
            assert 'sha256:' + hashlib.sha256(raw).hexdigest() == member['source_hash']
            raw_bytes += len(raw)
            # Freeze a snapshot interrupted halfway through a real record.
            lines = raw.splitlines(keepends=True)
            middle = max(1, len(lines) // 2)
            partial = b''.join(lines[:middle]) + lines[middle][:max(1, len(lines[middle]) // 2)]
            partial_source = target / (session + '-partial.jsonl')
            partial_source.write_bytes(partial)
            partial_db = target / (session + '-partial.sqlite')
            captured = run(partial_db, 'attach', partial_source, '--format', harness)
            partial_archive = target / (session + '-partial.bttrace')
            run(partial_db, 'pack', captured['session_id'], '--out', partial_archive)
            partial_document = run(partial_db, 'ingest', partial_archive)
            assert partial_document['sessions'][0]['health']['incomplete_tail']
            partial_recipient = target / (session + '-partial-import.sqlite')
            run(partial_recipient, 'import', partial_archive)
            partial_extracted = target / (session + '-partial-import.jsonl')
            run(partial_recipient, 'extract', captured['session_id'], '--out', partial_extracted)
            assert partial_extracted.read_bytes() == partial
            partials.append({'session_id': session, 'bytes': len(partial), 'roundtrip_equal': True})
        again = target / 'roundtrip.bttrace'
        repeated = run(recipient, 'pack', root, '--out', again)
        assert repeated['snapshot_hash'] == receipt['snapshot_hash']
        assert again.read_bytes() == archive.read_bytes()
        results.append({'harness': harness, 'task_id': task['id'], 'recorded_task_id': prior['task_id'], 'sessions': len(document['sessions']),
                        'source_bytes': raw_bytes, 'archive_bytes': archive.stat().st_size,
                        'snapshot_hash': receipt['snapshot_hash'], 'archive': str(archive),
                        'roundtrip_equal': True, 'rubric_checks': checks, 'partial_snapshots': partials,
                        'session_status': [{'session_id': s['session_id'], 'lifecycle': s['lifecycle'],
                                            'health': s['health'], 'inherited_events': sum(
                                                e['origin'] == 'inherited_context' for e in s['events'])}
                                           for s in document['sessions']]})
        (out / 'results.json').write_text(json.dumps(results, indent=2) + '\n')
    print(json.dumps([{k: r[k] for k in ['harness', 'sessions', 'source_bytes', 'archive_bytes', 'roundtrip_equal']}
                      for r in results], indent=2))


if __name__ == '__main__':
    main()
