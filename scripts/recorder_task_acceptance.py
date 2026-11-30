#!/usr/bin/env python3
"""Validate real delegated harness runs against fixed coding rubrics and bt-record.

Build bt-record first. Run the harnesses separately in isolated copies of the
coding fixtures, then pass --case HARNESS TASK WORKDIR SOURCE for each run.
This verifier never calls a model or trusts a model's own pass/fail claims.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile


def sha(data):
    return 'sha256:' + hashlib.sha256(data).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--case', nargs=4, action='append', required=True,
                        metavar=('HARNESS', 'TASK', 'WORKDIR', 'SOURCE'))
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[1]
    binary = repo / 'target/debug/bt-record'
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    logs, results = [], []

    def record(db, *argv):
        command = [str(binary), '--db', str(db), *map(str, argv)]
        result = subprocess.run(command, capture_output=True, text=True, timeout=180)
        logs.append({'command': command, 'exit_code': result.returncode, 'stderr': result.stderr})
        (out / 'commands.json').write_text(json.dumps(logs, indent=2) + '\n')
        if result.returncode:
            raise RuntimeError(result.stderr)
        return json.loads(result.stdout)

    for harness, task_name, workspace, source in args.case:
        task = json.loads((repo / f'examples/evals/coding/{task_name}.json').read_text())
        workspace, source = Path(workspace).resolve(), Path(source).resolve()
        directory = out / harness
        directory.mkdir()
        checks = []
        # Always run the checked-in oracle in a clean directory with only the
        # candidate artifacts. Models cannot replace the verifier or its imports.
        for variant in ['starter', 'reference', 'candidate']:
            with tempfile.TemporaryDirectory() as temporary:
                path = Path(temporary)
                files = {**task['files'], **task['verification_files']}
                for name in task['artifacts']:
                    if variant == 'candidate':
                        files[name] = (workspace / name).read_text()
                    elif variant == 'reference':
                        files[name] = (repo / 'examples/evals/coding/reference' / name).read_text()
                for name, content in files.items():
                    (path / name).parent.mkdir(parents=True, exist_ok=True)
                    (path / name).write_text(content)
                for criterion in task['rubric']:
                    check = subprocess.run(shlex.split(criterion['check']['command']), cwd=path,
                                           capture_output=True, text=True, timeout=30)
                    checks.append({'variant': variant, 'criterion': criterion['id'],
                                   'exit_code': check.returncode, 'output': check.stdout + check.stderr})
                    assert (check.returncode == 0) == (variant != 'starter'), checks[-1]
        for name, content in task['verification_files'].items():
            assert (workspace / name).read_text() == content, 'Harness modified verifier'
        assert json.loads((workspace / 'rubric.json').read_text()) == task['rubric']
        artifacts = {}
        for name in task['artifacts']:
            target = directory / 'artifacts' / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(workspace / name, target)
            artifacts[name] = sha(target.read_bytes())
        db = directory / 'capture.sqlite'
        captured = record(db, 'attach', source, '--children')
        task_graph = captured['task']
        assert len(task_graph['members']) >= 3, 'Expected parent plus implementation and review children'
        assert not task_graph['warnings'], task_graph['warnings']
        root = captured['root']
        share = record(db, 'share', root, '--children', '--out', directory / 'review')
        record(db, 'verify', directory / 'review', '--expected-snapshot', share['snapshot_hash'])
        recipient = directory / 'imported.sqlite'
        record(recipient, 'import', directory / 'review')
        assert record(recipient, 'inspect', root, '--children') == task_graph
        members = []
        for member in task_graph['members']:
            session = member['session_id']
            original, imported = directory / (session + '.jsonl'), directory / (session + '-imported.jsonl')
            record(db, 'extract', session, '--out', original)
            record(recipient, 'extract', session, '--out', imported)
            assert original.read_bytes() == imported.read_bytes()
            assert sha(original.read_bytes()) == member['source_hash']
            # Derive the source path from its preserved capture metadata.
            listed = record(db, 'list')
            source_path = next(Path(s[1]['path']) for s in listed if s[0]['session_id'] == session)
            with source_path.open('rb') as stream:
                assert stream.read(original.stat().st_size) == original.read_bytes()
            trace = record(db, 'inspect', session)
            members.append({'session_id': session, 'identity': member['identity'],
                            'models': trace['models'], 'kinds': trace['counts'],
                            'bytes': original.stat().st_size, 'source_hash': member['source_hash']})
        roundtrip = record(recipient, 'export', root, '--children', '--out', directory / 'roundtrip')
        assert roundtrip['snapshot_hash'] == share['snapshot_hash']
        results.append({'harness': harness, 'task_id': task['id'], 'rubric_checks': checks,
                        'artifacts': artifacts, 'members': members, 'task': task_graph,
                        'snapshot_hash': share['snapshot_hash'], 'roundtrip_equal': True,
                        'review': str(directory / 'review/index.html')})
        (out / 'results.json').write_text(json.dumps(results, indent=2) + '\n')
    print(json.dumps([{'harness': r['harness'], 'sessions': len(r['members']),
                       'roundtrip_equal': r['roundtrip_equal'], 'review': r['review']} for r in results], indent=2))


if __name__ == '__main__':
    main()
