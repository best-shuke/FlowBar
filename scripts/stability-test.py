#!/usr/bin/env python3
"""Exercise the packaged engine repeatedly with synthetic profiles in a private home.
No TUN, login item, subscription, provider, public DNS or external HTTP requests.
"""
import argparse
import http.client
import json
import os
from pathlib import Path
import platform
import signal
import socket
import statistics
import subprocess
import tempfile
import time
import urllib.parse
import uuid

ROOT = Path(__file__).resolve().parent.parent
SYSTEM = platform.system()
GUI, DATA = {
    'Darwin': ('FlowBar.app/Contents/MacOS/FlowBar', 'Library/Application Support/FlowBar'),
    'Windows': ('FlowBar/FlowBar.exe', 'FlowBar'),
    'Linux': ('FlowBar/flowbar', '.local/share/flowbar'),
}[SYSTEM]
TOKEN = 'flowbar-local-smoke-test-token'


def profile():
    names = [f'节点 {i:03d}' for i in range(172)]
    proxies = [dict(name=name, type='socks5', server='127.0.0.1', port=9) for name in names]
    groups = [dict(name='选择 / 区域', type='select', proxies=names)]
    for i in range(42):
        groups.append(dict(name=f'应用 {i}', type='select',
                           proxies=['选择 / 区域', *names, 'REJECT']))
    rules = [f'DOMAIN,app{i}.invalid,应用 {i % 42}' for i in range(3490)]
    return {'proxies': proxies, 'proxy-groups': groups, 'rules': [*rules, 'MATCH,REJECT']}


def ports():
    # A mixed listener needs both TCP and UDP, not just a free TCP socket.
    with socket.socket() as proxy, socket.socket() as controller, socket.socket(type=socket.SOCK_DGRAM) as udp:
        proxy.bind(('127.0.0.1', 0))
        udp.bind(proxy.getsockname())
        controller.bind(('127.0.0.1', 0))
        return proxy.getsockname()[1], controller.getsockname()[1]


def api(port, path, choice=None):
    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
    try:
        body = json.dumps({'name': choice}) if choice else None
        conn.request('PUT' if choice else 'GET', path, body, {
            'Authorization': 'Bearer ' + TOKEN, 'Content-Type': 'application/json'})
        response = conn.getresponse()
        assert response.status == (204 if choice else 200), response.status
        payload = response.read()
        return json.loads(payload) if payload else None
    finally:
        conn.close()


def cycle(binary, env, data, runtime, proxy, controller, iteration, *, interrupt=False):
    session = data / 'Sessions' / str(uuid.uuid4())
    session.mkdir(parents=True)
    config = session / 'config.yaml'
    config.write_text(runtime, encoding='utf-8')
    stop = session / 'stop'
    status = session / 'status.json'
    process = subprocess.Popen([binary, '--user-supervise', str(os.getpid()), session.name], env=env,
                               stderr=subprocess.DEVNULL if interrupt else None)
    try:
        deadline = time.monotonic() + 15
        while not status.exists():
            assert process.poll() is None and time.monotonic() < deadline, 'startup timed out'
            time.sleep(.02)
        assert json.loads(status.read_text())['state'] == 'running'
        assert not config.exists(), 'runtime credentials left on disk'
        assert not (data / 'Data/logbook').exists(), 'unexpected persistent database'
        groups = api(controller, '/proxies')['proxies']
        assert len(groups['选择 / 区域']['all']) == 172
        assert groups['选择 / 区域']['now'] == '节点 000', 'shared core cache leaked a previous choice'
        assert all(groups[f'应用 {i}']['now'] == '选择 / 区域' for i in range(42))
        assert groups['FB · ChatGPT']['now'] == 'FB · 默认代理'
        assert groups['FB · Claude']['now'] == 'FB · 默认代理'
        for i in range(10):
            group = 'FB · ChatGPT' if i % 2 else '选择 / 区域'
            path = '/proxies/' + urllib.parse.quote(group, safe='')
            name = f'节点 {(iteration * 10 + i) % 172:03d}'
            api(controller, path, name)
            assert api(controller, path)['now'] == name
        assert api(controller, '/proxies')['proxies']['FB · Claude']['now'] == 'FB · 默认代理'
        start = time.monotonic()
        if interrupt:
            # Only target this test's own child with this session's unique config path.
            pid = json.loads(status.read_text())['core_pid']
            identity = subprocess.check_output(
                ['ps', '-ww', '-p', str(pid), '-o', 'ppid=', '-o', 'command='], text=True)
            parent, command = identity.strip().split(maxsplit=1)
            if int(parent) != process.pid or str(config) not in command or process.poll() is not None:
                raise RuntimeError('could not verify ownership of test core')
            os.kill(pid, signal.SIGKILL)
            assert process.wait(timeout=10) != 0
            assert json.loads(status.read_text())['state'] == 'failed'
        else:
            stop.touch()
            assert process.wait(timeout=10) == 0
            assert json.loads(status.read_text())['state'] == 'stopped'
        assert not list((session / 'controllers').glob('*.json')), 'controller secret left behind'
        elapsed = time.monotonic() - start
        for port in (controller, proxy):
            with socket.socket() as sock:
                sock.settimeout(.3)
                assert sock.connect_ex(('127.0.0.1', port)) != 0, 'listener leaked'
        return elapsed
    finally:
        if process.poll() is None:
            stop.touch()
            process.wait(timeout=15)


def failed_start(binary, env, data, runtime, scenario):
    session = data / 'Sessions' / str(uuid.uuid4())
    session.mkdir(parents=True)
    if scenario == 'cancel':
        (session / 'stop').touch()
    elif scenario == 'bad core config':
        assert 'type: socks5' in runtime
        runtime = runtime.replace('type: socks5', 'type: unknown-proxy', 1)
    config = session / 'config.yaml'
    config.write_text(runtime, encoding='utf-8')
    result = subprocess.run([binary, '--user-supervise', str(os.getpid()), session.name],
                            env=env, capture_output=True, timeout=15)
    assert result.returncode != 0, scenario
    assert json.loads((session / 'status.json').read_text())['state'] == 'failed', scenario
    assert not config.exists(), scenario
    if scenario == 'bad core config':
        assert 'unknown-proxy' in (session / 'core.log').read_text(encoding='utf-8'), scenario


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--cycles', type=int, default=5)
    parser.add_argument('--binary', type=Path, default=ROOT / 'dist' / GUI)
    args = parser.parse_args()
    if args.cycles < 1:
        parser.error('--cycles must be positive')
    with tempfile.TemporaryDirectory(prefix='flowbar-stability-') as tmp:
        env = dict(os.environ, HOME=tmp, LOCALAPPDATA=tmp, USERPROFILE=tmp)
        data = Path(tmp) / DATA
        (data / 'Profiles').mkdir(parents=True)
        (data / 'Data').mkdir()
        source = data / 'Profiles/stress.yaml'
        source.write_text(json.dumps(profile(), ensure_ascii=False), encoding='utf-8')
        (data / 'settings.json').write_text(json.dumps({
            'profileName': 'stress', 'autoConnect': False, 'autoUpdate': False, 'tun': False,
            'routing': {'stress': {'mode': 'enhanced', 'rules': [
                {'kind': 'Process', 'value': 'FlowBarTest', 'target': '工作'}]}},
            'selections': {'选择 / 区域': '节点 171', 'FB · ChatGPT': '节点 038',
                           'FB · 自定 · 工作': '节点 039'}
        }), encoding='utf-8')
        target = data / 'runtime.yaml'
        subprocess.run([args.binary, '--render', source, target, '--enhanced'], check=True, env=env)
        proxy, controller = ports()
        runtime = target.read_text(encoding='utf-8').replace('mixed-port: 17890', f'mixed-port: {proxy}')
        runtime = runtime.replace('127.0.0.1:19090', f'127.0.0.1:{controller}')
        assert f'mixed-port: {proxy}' in runtime and f'127.0.0.1:{controller}' in runtime
        times = [cycle(args.binary, env, data, runtime, proxy, controller, i) for i in range(args.cycles)]
        print(f'PASS {args.cycles} restarts on the same ports, {10 * args.cycles} selections, '
              f'stop median {statistics.median(times):.3f}s, max {max(times):.3f}s', flush=True)
        subprocess.run([args.binary, '--engine-smoke'], env=env, check=True, timeout=70)
        sessions = list((data / 'Sessions').iterdir())
        assert len(sessions) <= 5 and not any((s / 'config.yaml').exists() for s in sessions)
        assert all(json.loads((s / 'status.json').read_text())['state'] == 'stopped' for s in sessions)
        print('PASS enhanced plan over 172 nodes, 43 base groups, 3491 base rules, clean shutdown and session pruning')
        failed_start(args.binary, env, data, runtime, 'cancel')
        failed_start(args.binary, env, data, runtime, 'bad core config')
        with socket.socket() as occupied:
            occupied.bind(('127.0.0.1', 0))
            occupied.listen()
            busy = runtime.replace(f'127.0.0.1:{controller}', f'127.0.0.1:{occupied.getsockname()[1]}')
            failed_start(args.binary, env, data, busy, 'busy port')
        if SYSTEM in ('Linux', 'Darwin'):
            cycle(args.binary, env, data, runtime, proxy, controller, 0, interrupt=True)
            print('PASS unexpected core exit reported as failed, both ports released')
        cycle(args.binary, env, data, runtime, proxy, controller, 0)
        print('PASS cancelled startup, core config error, busy port, credential cleanup and recovery')


if __name__ == '__main__':
    main()
