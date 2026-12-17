#!/usr/bin/env python3
"""Known-outcome coding acceptance through the native Belltower CLI.

The Python driver only prepares fixtures, checks reference solutions, and invokes
native commands. Runner models, graders, and executable checks run in Belltower.
"""
import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import urllib.request


def validate_oracles(repo):
    records = []
    for path in sorted((repo / 'examples/evals/coding').glob('*.json')):
        task = json.loads(path.read_text())
        kinds = ['starter', 'reference'] + (['reject_all'] if 'summarize.py' in task['artifacts'] else [])
        for kind in kinds:
            with tempfile.TemporaryDirectory() as temporary:
                workspace = Path(temporary)
                files = {**task['files'], **task['verification_files']}
                if kind == 'reference':
                    for name in task['artifacts']:
                        files[name] = (path.parent / 'reference' / name).read_text()
                if kind == 'reject_all':
                    files['summarize.py'] = 'import sys\nprint("error", file=sys.stderr)\nraise SystemExit(2)\n'
                for name, content in files.items():
                    (workspace / name).parent.mkdir(parents=True, exist_ok=True)
                    (workspace / name).write_text(content)
                for criterion in task['rubric']:
                    result = subprocess.run(criterion['check']['command'], shell=True, cwd=workspace,
                                            capture_output=True, text=True, timeout=20)
                    assert result.returncode == (0 if kind == 'reference' else 1), (path, kind, result.stderr)
                    records.append({'task': task['id'], 'implementation': kind,
                                    'criterion': criterion['id'], 'exit_code': result.returncode,
                                    'output': result.stdout + result.stderr})
    return records


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--resume', action='store_true')
    parser.add_argument('--oracles-only', action='store_true')
    parser.add_argument('--models', nargs='+', default=['qwen3.5:latest', 'llama3.2:latest'])
    parser.add_argument('--grader-models', nargs='+', help='Defaults to the runner models')
    parser.add_argument('--tasks', nargs='+', choices=['csv-summary', 'intervals'], help='Defaults to both coding tasks')
    parser.add_argument('--seeds', default='11,12')
    parser.add_argument('--timeout-secs', default='240')
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[1]
    root = args.out.resolve()
    root.mkdir(parents=True, exist_ok=args.resume)
    validation = validate_oracles(repo)
    if not (root / 'oracle-validation.json').exists():
        (root / 'oracle-validation.json').write_text(json.dumps(validation, indent=2))
    if args.oracles_only:
        return
    config = root / 'config'
    config.mkdir(exist_ok=args.resume)
    (config / 'config.toml').write_text('''[connections.local]
provider = "ollama"
base_url = "http://127.0.0.1:11434/v1"
default_model = "qwen3.5:latest"
[context]
reserve_tokens = 4096
''')
    with urllib.request.urlopen('http://127.0.0.1:11434/api/tags') as response:
        (root / 'installed-models.json').write_bytes(response.read())
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    base = f'http://127.0.0.1:{port}'
    database = root / 'sessions.sqlite'
    env = {**os.environ, 'BELLTOWER_CONFIG_DIR': str(config), 'BELLTOWER_AUTH_STORE': 'file'}
    cli = repo / 'target/debug/belltower'
    host = ['--server', base, '--database', str(database), '--timeout-secs', args.timeout_secs]
    log = (root / 'server.log').open('a')
    server = subprocess.Popen([str(repo / 'target/debug/bt-server'), '--host', '127.0.0.1', '--port', str(port), '--database', str(database)], env=env, stdout=log, stderr=log)

    def command(arguments):
        result = subprocess.run([str(cli), *map(str, arguments)], env=env, capture_output=True, text=True, timeout=4500)
        with (root / 'commands.jsonl').open('a') as stream:
            stream.write(json.dumps({'arguments': list(map(str, arguments)), 'exit_code': result.returncode,
                                     'stdout': result.stdout, 'stderr': result.stderr}) + '\n')
        if result.returncode:
            if list(arguments[:2]) == ['eval', 'grade']:
                try:
                    assessment = json.loads(result.stdout)
                    if assessment.get('error') and assessment.get('grade') is None:
                        return result.stdout
                except json.JSONDecodeError:
                    pass
            raise RuntimeError(f'{arguments}: {result.returncode}\n{result.stdout}\n{result.stderr}')
        return result.stdout

    runs = []
    try:
        for _ in range(200):
            if server.poll() is not None:
                raise RuntimeError('native server exited; inspect server.log')
            try:
                urllib.request.urlopen(base + '/health', timeout=.2).close()
                break
            except OSError:
                time.sleep(.05)
        else:
            raise RuntimeError('native server did not start')
        for task in sorted((repo / 'examples/evals/coding').glob('*.json')):
            if args.tasks and task.stem not in args.tasks:
                continue
            run = root / task.stem
            runs.append(run)
            if not (run / 'run.json').exists():
                print(f'Running {task.stem}: {args.models}, seeds {args.seeds}', flush=True)
                command(['eval', 'run', task, '--out', run, *sum((['--target', 'local:' + m] for m in args.models), []), '--seeds', args.seeds, *host])
            elif args.resume:
                command(['eval', 'recover', run, *host])
            print(f'Frozen {task.stem}', flush=True)
        for model in args.grader_models or args.models:
            for run in runs:
                manifest = json.loads((run / 'run.json').read_text())
                for trial in manifest['trials']:
                    trial_dir = run / trial['id']
                    existing = [json.loads(p.read_text()) for p in (trial_dir / 'assessments').glob('*.json')]
                    if any(a['assessor'].get('target', {}).get('model') == model for a in existing):
                        continue
                    print(f'Grading {run.name}/{trial["id"]} with {model}', flush=True)
                    command(['eval', 'grade', run, trial['id'], '--target', 'local:' + model, *host])
        comparisons = []
        for run in runs:
            comparison = json.loads(command(['eval', 'compare', run, '--json']))
            comparisons.append(comparison)
            (run / 'comparison.json').write_text(json.dumps(comparison, indent=2))
            for row in comparison['trials']:
                trial_dir = run / row['trial']['id']
                inspection = json.loads(command(['eval', 'inspect', run, row['trial']['id'], '--json']))
                imported = trial_dir / 'roundtrip.sqlite'
                if not imported.exists():
                    command(['session', 'import', trial_dir / 'frozen/trace.bt', '--database', imported])
                if not (trial_dir / 'roundtrip.bt').exists():
                    command(['session', 'export', inspection['evidence']['session']['session_id'], '--database', imported, '--out', trial_dir / 'roundtrip.bt'])
                assert json.loads((trial_dir / 'roundtrip.bt/manifest.json').read_text())['bundle_hash'] == inspection['snapshot']['bundle_hash']
        (root / 'results.json').write_text(json.dumps({'runs': comparisons, 'result': 'completed'}, indent=2))
        command(['eval', 'report', *runs, '--out', root / 'review.html'])
        print(root / 'review.html', flush=True)
    finally:
        server.terminate()
        try:
            server.wait(10)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()
        log.close()


if __name__ == '__main__':
    main()
