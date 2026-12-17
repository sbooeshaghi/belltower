#!/usr/bin/env python3
"""Exercise native eval CLI/server with fixture failures or real local models.

Build belltower and bt-server first. All state and evidence stays under --out.
The fixture's synthetic human review is a test; live runs leave human review pending.
"""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import threading
import time
import urllib.request


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--bin-dir', type=Path, default=Path(__file__).resolve().parents[1] / 'target/debug')
    parser.add_argument('--live', action='store_true')
    parser.add_argument('--resume-live', action='store_true', help='Finish missing live checks without rerunning completed trials or graders')
    args = parser.parse_args()
    root = args.out.resolve()
    if args.resume_live and not args.live:
        parser.error('--resume-live requires --live')
    root.mkdir(parents=True, exist_ok=args.resume_live)
    repo = Path(__file__).resolve().parents[1]
    cli = args.bin_dir.resolve() / 'belltower'
    server_bin = args.bin_dir.resolve() / 'bt-server'
    requests = []
    release = threading.Event()
    request_lock = threading.Lock()

    class Provider(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"data":[{"id":"fixture"}]}')

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            with request_lock:
                requests.append(request)
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            last = next((m.get('content', '') for m in reversed(request['messages']) if m['role'] == 'user'), '')
            is_grader = 'FROZEN EVIDENCE:' in last
            self_check = 'Now self-assess your outcome' in last
            model = request['model']
            answer = '372' if request.get('seed') != 12 else '373'
            if self_check:
                captured = last.split('CAPTURED TASK ANSWER (JSON): ', 1)[1].split('\n', 1)[0]
                assert json.loads(captured) == answer, 'self-check must receive the observed task answer'
            grade = {'scores': [{'criterion': 'correctness', 'score': int(answer == '372'), 'reason': 'The task answer is ' + answer}], 'summary': 'Exact answer assessment'}
            if is_grader:
                packet = json.loads(last.split('FROZEN EVIDENCE:\n', 1)[1])
                answer = packet['evidence']['answer']
                grade['scores'][0]['score'] = int(answer == '372')
                grade['scores'][0]['reason'] = 'Frozen task answer is ' + answer
            content = json.dumps(grade) if (is_grader or self_check) else answer
            if is_grader and model == 'grader':
                content = 'Evidence example:\n```python\nprint("fixture")\n```\nAssessment:\n```json\n' + content + '\n```'
            delta = {'content': content}
            finish = 'stop'
            if model == 'grader-tool':
                delta = {'tool_calls': [{'index': 0, 'id': 'forbidden-write', 'type': 'function', 'function': {'name': 'write', 'arguments': json.dumps({'path': 'grader-mutated.txt', 'content': 'bad'})}}]}
                finish = 'tool_calls'
            delta["reasoning"] = "fixture check"
            try:
                payload = {'choices': [{'delta': delta, 'finish_reason': None if model in ('disconnect', 'hang', 'grader-hang') else finish}]}
                if model == 'fixture-long':
                    # Force canonical terminal events beyond the API's 500-event page.
                    for _ in range(600):
                        self.wfile.write(b'data: {"choices":[{"delta":{"reasoning_content":"r"},"finish_reason":null}]}\n\n')
                self.wfile.write(('data: ' + json.dumps(payload) + '\n\n').encode())
                self.wfile.flush()
                if model in ('hang', 'grader-hang'):
                    release.wait(60)
                    return
                if model == 'disconnect':
                    return
                self.wfile.write(b'data: {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}\n\ndata: [DONE]\n\n')
                self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):
                pass

    provider = None
    if not args.live:
        provider = ThreadingHTTPServer(('127.0.0.1', 0), Provider)
        threading.Thread(target=provider.serve_forever, daemon=True).start()
    backend_port = 11434 if args.live else provider.server_port
    config = root / 'config'
    config.mkdir(exist_ok=args.resume_live)
    (config / 'config.toml').write_text(f'''[connections.local]
provider = "ollama"
base_url = "http://127.0.0.1:{backend_port}/v1"
default_model = "qwen3.5:latest"
[connections.compat]
provider = "openai-compatible"
base_url = "http://127.0.0.1:{backend_port}/v1"
default_model = "fixture"
[context]
reserve_tokens = 4096
''')
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    base = f'http://127.0.0.1:{port}'
    database = root / 'sessions.sqlite'
    env = {**os.environ, 'BELLTOWER_CONFIG_DIR': str(config), 'BELLTOWER_AUTH_STORE': 'file'}
    host = ['--server', base, '--database', str(database), '--timeout-secs', '240' if args.live else '10']
    server_log = (root / 'server.log').open('a' if args.resume_live else 'w')
    server = subprocess.Popen([str(server_bin), '--host', '127.0.0.1', '--port', str(port), '--database', str(database)], env=env, stdout=server_log, stderr=server_log)

    def command(arguments, expected=0):
        result = subprocess.run([str(cli), *map(str, arguments)], env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=1200)
        if args.live and result.returncode == 1 and list(arguments[:2]) == ['eval', 'grade']:
            try:
                assessment = json.loads(result.stdout)
                if assessment.get('grade') is None and assessment.get('error'):
                    return result.stdout  # Validly recorded failed model judgment, not a harness failure.
            except json.JSONDecodeError:
                pass
        if result.returncode != expected:
            raise AssertionError(f'{arguments}: {result.returncode}\n{result.stdout}\n{result.stderr}')
        return result.stdout

    def compare(run):
        value = json.loads(command(['eval', 'compare', run, '--json']))
        (run / 'comparison.json').write_text(json.dumps(value, indent=2))
        return value

    def raw_calls():
        with sqlite3.connect(database) as db:
            rows = db.execute('SELECT content FROM raw_chunks').fetchall()
        return [json.loads(row[0]) for row in rows]

    try:
        for _ in range(200):
            if server.poll() is not None:
                raise RuntimeError((root / 'server.log').read_text()[-5000:])
            try:
                urllib.request.urlopen(base + '/health', timeout=.2).close()
                break
            except OSError:
                time.sleep(.05)
        else:
            raise RuntimeError('server startup timed out')
        task = repo / 'examples/evals/exact-answer.json'
        run = root / 'arithmetic'
        targets = ['local:qwen3.5:latest', 'local:llama3.2:latest'] if args.live else ['local:fixture-a', 'local:fixture-b', 'compat:fixture']
        repeats = 1 if args.live else 2
        if not (run / 'run.json').exists():
            command(['eval', 'run', task, '--out', run, *sum((['--target', t] for t in targets), []), '--seeds', '11,12', '--repeats', str(repeats), *host])
        report = compare(run)
        assert len(report['trials']) == len(targets) * 2 * repeats
        assert {row['trial']['repeat'] for row in report['trials']} == set(range(repeats))
        workspaces = []
        for row in report['trials']:
            assert row['status'] != 'unfrozen'
            trial = row['trial']['id']
            workspaces.append((run / trial / 'workspace').resolve())
            inspection = json.loads(command(['eval', 'inspect', run, trial, '--json']))
            assert inspection['snapshot']['snapshot_hash'] == row['snapshot_hash']
            if not args.live:
                assert row['status'] == 'completed', row
                assert row['self_check'] is not None, row
                assert row['checks'][0]['passed'] == (row['answer'] == '372')
                assert row['trial']['effective_seed'] == (None if row['trial']['target']['connection'] == 'compat' else row['trial']['requested_seed'])
            grader = 'local:qwen3.5:latest' if args.live else 'local:grader'
            if not list((run / trial / 'assessments').glob('*.json')):
                output = command(['eval', 'grade', run, trial, '--target', grader, *host])
                (run / trial / 'grader-result.json').write_text(output)
            frozen = run / trial / 'frozen' / 'trace.bt'
            imported = run / trial / 'import.sqlite'
            if not imported.exists():
                command(['session', 'import', frozen, '--database', imported])
            sid = inspection['evidence']['session']['session_id']
            roundtrip = run / trial / 'roundtrip.bt'
            if not roundtrip.exists():
                command(['session', 'export', sid, '--database', imported, '--out', roundtrip])
            assert json.loads((roundtrip / 'manifest.json').read_text())['bundle_hash'] == inspection['snapshot']['bundle_hash']
        assert len(set(workspaces)) == len(workspaces)
        report = compare(run)
        assert not any(row['human_reviewed'] for row in report['trials'])
        if args.live:
            files = root / 'files'
            if not (files / 'run.json').exists():
                command(['eval', 'run', repo / 'examples/evals/file-task.json', '--out', files, '--target', 'local:qwen3.5:latest', '--seeds', '11,12', *host])
            file_report = compare(files)
            for row in file_report['trials']:
                if not list((files / row['trial']['id'] / 'assessments').glob('*.json')):
                    command(['eval', 'grade', files, row['trial']['id'], '--target', 'local:qwen3.5:latest', *host])
            file_report = compare(files)
        else:
            trial = report['trials'][0]['trial']['id']
            before_hash = report['trials'][0]['snapshot_hash']
            command(['eval', 'grade', run, trial, '--target', 'local:grader-tool', *host], expected=1)
            assert not (run / trial / 'workspace/grader-mutated.txt').exists()
            assert compare(run)['trials'][0]['snapshot_hash'] == before_hash
            # Kill the controller during grading, then recover/freeze without a second model call.
            grader_process = subprocess.Popen([str(cli), 'eval', 'grade', str(run), trial, '--target', 'local:grader-hang', *host], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            for _ in range(200):
                if any(r.get('kind') == 'http_request' and r['body']['model'] == 'grader-hang' for r in raw_calls()):
                    time.sleep(.1)
                    break
                time.sleep(.05)
            else:
                grader_process.kill()
                raise AssertionError('grader did not dispatch')
            grader_process.kill()
            grader_process.wait()
            command(['eval', 'recover', run, *host])
            recovered = compare(run)['trials'][0]
            assert not recovered['unfinished_graders']
            interrupted_grade = [a for a in recovered['assessments'] if a['assessor'].get('target', {}).get('model') == 'grader-hang']
            assert len(interrupted_grade) == 1 and interrupted_grade[0]['grade'] is None
            assert 'interrupted' in interrupted_grade[0]['error']
            assert sum(r['model'] == 'grader-hang' for r in requests) == 1
            # Explicit synthetic human review: stale hashes rejected, valid review appended.
            scores = root / 'synthetic-review.json'
            scores.write_text(json.dumps({'scores':[{'criterion':'correctness','score':1,'reason':'Synthetic fixture test: answer is 372'}], 'summary':'Synthetic test only'}))
            command(['eval','review',run,trial,'--snapshot','stale','--reviewer','synthetic test reviewer','--scores',scores], expected=1)
            command(['eval','review',run,trial,'--snapshot',before_hash,'--reviewer','synthetic test reviewer','--scores',scores])
            assert compare(run)['trials'][0]['human_reviewed']
            failure = root / 'disconnect'
            command(['eval', 'run', task, '--out', failure, '--target', 'local:disconnect', *host])
            failed = compare(failure)['trials'][0]
            assert failed['status'].startswith('failed:'), failed
            assert failed['self_check'] is None
            interrupted = root / 'interrupted'
            process = subprocess.Popen([str(cli), 'eval','run',str(task),'--out',str(interrupted),'--target','local:hang',*host],env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            for _ in range(200):
                if any(r.get('kind') == 'http_request' and r['body']['model'] == 'hang' for r in raw_calls()):
                    time.sleep(.1)
                    break
                time.sleep(.05)
            else:
                process.kill()
                raise AssertionError('hang trial did not dispatch')
            process.kill()
            process.wait()
            command(['eval','recover',interrupted,*host])
            assert compare(interrupted)['trials'][0]['status'] == 'interrupted'
            assert sum(r['model'] == 'hang' for r in requests) == 1
            (root / 'provider-requests.json').write_text(json.dumps(requests,indent=2))
            assert all('tools' not in r for r in requests if r['model'].startswith('grader'))
            assert all('seed' not in r for r in requests if r['model'] == 'fixture')
            # Native executable checks reconstruct captured code, keep evaluator
            # fixtures out of the runner workspace, and retain canonical terminals.
            for name, shell, timeout, status in [
                ('pass', 'python3 verify.py', 5, 'passed'),
                ('fail', 'python3 -c "raise AssertionError(\'known failure\')"', 5, 'failed'),
                ('timeout', 'python3 -c "import time; time.sleep(3)"', 1, 'error'),
                ('unavailable', 'belltower_nonexistent_check_program', 5, 'error'),
            ]:
                definition = {'version': 1, 'id': 'command-' + name, 'prompt': 'Reply with 372.',
                    'files': {'candidate.py': 'VALUE = 42\n'}, 'artifacts': ['candidate.py'],
                    'verification_files': {'verify.py': 'from candidate import VALUE\nassert VALUE == 42\nprint("verified captured code")\n'},
                    'rubric': [{'id': 'correctness', 'description': 'The command succeeds.', 'max_score': 1,
                        'check': {'kind': 'command', 'command': shell, 'timeout_seconds': timeout}}]}
                task_path = root / (name + '-task.json')
                task_path.write_text(json.dumps(definition))
                command_run = root / ('command-' + name)
                command(['eval', 'run', task_path, '--out', command_run, '--target', 'local:fixture-long' if name == 'pass' else 'local:fixture-a', *host])
                row = compare(command_run)['trials'][0]
                checked = row['checks'][0]
                assert checked['detail']['status'] == status, checked
                assert checked['detail']['event_id'], checked
                assert (checked['score'] is None) == (status == 'error'), checked
                trial_dir = command_run / row['trial']['id']
                assert not (trial_dir / 'workspace/verify.py').exists()
                inspection = json.loads(command(['eval', 'inspect', command_run, row['trial']['id'], '--json']))
                native_events = [json.loads(line) for line in (trial_dir / 'frozen/trace.bt/events.jsonl').read_text().splitlines()]
                if name == 'pass':
                    assert len(native_events) > 500
                assert any(e['event']['event_id'] == checked['detail']['event_id'] and e['event_kind'] == 'tool.execution.finished' for e in native_events)
                imported = trial_dir / 'import.sqlite'
                command(['session', 'import', trial_dir / 'frozen/trace.bt', '--database', imported])
                command(['session', 'export', inspection['evidence']['session']['session_id'], '--database', imported, '--out', trial_dir / 'roundtrip.bt'])
                assert json.loads((trial_dir / 'roundtrip.bt/manifest.json').read_text())['bundle_hash'] == inspection['snapshot']['bundle_hash']
            # Kill the controller while a native check (not a model turn) runs.
            # Recovery must use the original committed terminal and never rerun the check.
            definition['id'] = 'interrupted-check'
            definition['rubric'][0]['check'] = {'kind': 'command', 'command': 'python3 -c "import time; time.sleep(3); print(42)"', 'timeout_seconds': 5}
            task_path = root / 'interrupted-check-task.json'
            task_path.write_text(json.dumps(definition))
            check_run = root / 'interrupted-check'
            process = subprocess.Popen([str(cli), 'eval', 'run', str(task_path), '--out', str(check_run), '--target', 'local:fixture-a', *host], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            for _ in range(200):
                intents = list(check_run.glob('*/checks/0.intent.json'))
                if intents:
                    prepared = json.loads(intents[0].read_text())['command']
                    with sqlite3.connect(database) as db:
                        events = [json.loads(row[0]) for row in db.execute("SELECT event_json FROM events WHERE event_kind='tool.call.requested'")]
                    if any(e['payload']['ToolCallRequested']['arguments'].get('command') == prepared for e in events):
                        break
                time.sleep(.05)
            else:
                process.kill()
                raise AssertionError('native command check did not dispatch')
            process.kill()
            process.wait()
            command(['eval', 'recover', check_run, *host])
            checked = compare(check_run)['trials'][0]['checks'][0]
            assert checked['score'] == 1 and checked['detail']['status'] == 'passed', checked
            assert checked['detail']['output']['status'] == 0 and checked['detail']['output']['stdout'] == '42', checked
            frozen = next(check_run.glob('*/frozen/trace.bt/events.jsonl'))
            terminal = [entry['event'] for entry in map(json.loads, frozen.read_text().splitlines())
                        if entry['event_kind'] == 'tool.execution.finished']
            assert [event['event_id'] for event in terminal] == [checked['detail']['event_id']], checked
            with sqlite3.connect(database) as db:
                events = [json.loads(row[0]) for row in db.execute("SELECT event_json FROM events WHERE event_kind='tool.call.requested'")]
            assert sum(e['payload']['ToolCallRequested']['arguments'].get('command') == prepared for e in events) == 1
        (root / 'report.json').write_text(json.dumps({'mode':'live' if args.live else 'fixture','arithmetic':report,'file_tasks':file_report if args.live else None,'result':'completed'},indent=2))
        print(root / 'report.json')
    finally:
        release.set()
        server.terminate()
        try:
            server.wait(10)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()
        server_log.close()
        if provider:
            provider.shutdown()


if __name__ == '__main__':
    main()
