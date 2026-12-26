#!/usr/bin/env python3
"""Exercises the real bundled core on loopback. Never enables TUN or changes system proxy/DNS."""
import http.client
import http.server
import json
import os
from pathlib import Path
import platform
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
import urllib.parse
import uuid

ROOT = Path(__file__).resolve().parent.parent
SYSTEM = platform.system()
if SYSTEM == 'Darwin':
    GUI = ROOT / 'dist/FlowBar.app/Contents/MacOS/FlowBar'
    CORE = ROOT / 'dist/FlowBar.app/Contents/Resources/mihomo'
    HOME = Path.home() / 'Library/Application Support/FlowBar'
elif SYSTEM == 'Windows':
    GUI = ROOT / 'dist/FlowBar/FlowBar.exe'
    CORE = ROOT / 'dist/FlowBar/mihomo.exe'
    HOME = Path(os.environ['LOCALAPPDATA']) / 'FlowBar'
else:
    GUI = ROOT / 'dist/FlowBar/flowbar'
    CORE = ROOT / 'dist/FlowBar/mihomo'
    HOME = Path.home() / '.local/share/flowbar'
DATA = HOME / 'Data'
TOKEN = 'flowbar-local-smoke-test-token'
sockets = [socket.socket() for _ in range(3)]
for sock in sockets:
    sock.bind(('127.0.0.1', 0))
PROXY_PORT, CONTROLLER_PORT, DNS_PORT = [sock.getsockname()[1] for sock in sockets]
for sock in sockets:
    sock.close()

def api(path, method='GET', body=None, authorized=True):
    conn = http.client.HTTPConnection('127.0.0.1', CONTROLLER_PORT, timeout=2)
    headers = {'Authorization': 'Bearer ' + TOKEN} if authorized else {}
    if body is not None:
        body = json.dumps(body).encode()
        headers['Content-Type'] = 'application/json'
    conn.request(method, path, body=body, headers=headers)
    response = conn.getresponse()
    payload = response.read()
    conn.close()
    return response.status, json.loads(payload) if payload else {}

def render(source, target, tun=False, enhanced=False):
    subprocess.run([str(GUI), '--render', str(source), str(target)] + (['--tun'] if tun else [])
                   + (['--enhanced'] if enhanced else []),
                   check=True, capture_output=True)
    # --render uses the application's default ports; isolate each test instance.
    text = target.read_text(encoding='utf-8')
    text = text.replace('mixed-port: 17890', f'mixed-port: {PROXY_PORT}')
    text = text.replace('127.0.0.1:19090', f'127.0.0.1:{CONTROLLER_PORT}')
    text = text.replace('127.0.0.1:15353', f'127.0.0.1:{DNS_PORT}')
    target.write_text(text, encoding='utf-8')

def validate(path, directory):
    result = subprocess.run([str(CORE), '-t', '-d', str(directory), '-f', str(path)],
                            capture_output=True, timeout=60)
    if result.returncode:
        raise RuntimeError('mihomo rejected the generated config')

def launch(config, directory, log):
    env = {'HOME': str(Path.home()), 'PATH': '/usr/bin:/bin:/usr/sbin:/sbin'}
    if SYSTEM == 'Windows':
        env = {name: os.environ[name] for name in ('SystemRoot', 'TEMP', 'USERPROFILE') if name in os.environ}
    process = subprocess.Popen([str(CORE), '-d', str(directory), '-f', str(config)],
                               stdout=log, stderr=log, env=env)
    for _ in range(100):
        try:
            if api('/version')[0] == 200:
                return process
        except (OSError, http.client.HTTPException):
            pass
        if process.poll() is not None:
            raise RuntimeError('mihomo exited during startup')
        time.sleep(.1)
    process.terminate()
    process.wait(timeout=8)
    raise RuntimeError('mihomo did not become ready')

def first_request(url):
    """The first request through a new core, which must pass. mihomo answers its controller
    before it binds the proxy port, and closes proxied connections (HTTP 502) until it has
    finished loading the config."""
    deadline = time.time() + 10
    while True:
        conn = http.client.HTTPConnection('127.0.0.1', PROXY_PORT, timeout=3)
        try:
            conn.request('GET', url)
            response = conn.getresponse()
            payload = response.read()
            if response.status != 502 or time.time() > deadline:
                return response.status, payload
        except ConnectionRefusedError:
            if time.time() > deadline:
                raise
        finally:
            conn.close()
        time.sleep(.1)

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'flowbar-direct-ok')
    def log_message(self, *_):
        pass

class LocalDns(socketserver.BaseRequestHandler):
    """Answer a single uncompressed A question with loopback and record its name."""
    def handle(self):
        packet, sock = self.request
        end = packet.index(0, 12)
        labels = []
        at = 12
        while at < end:
            size = packet[at]
            labels.append(packet[at + 1:at + 1 + size].decode('ascii').lower())
            at += 1 + size
        self.server.queries.add('.'.join(labels))
        answer = b''
        if packet[end + 1:end + 5] == b'\x00\x01\x00\x01':
            answer = b'\xc0\x0c\x00\x01\x00\x01\x00\x00\x00\x1e\x00\x04\x7f\x00\x00\x01'
        header = packet[:2] + b'\x81\x80\x00\x01' + bytes([0, int(bool(answer))]) + bytes(4)
        sock.sendto(header + packet[12:end + 5] + answer, self.client_address)


class MockProxy(Handler):
    # Terminate the tunnel here. Never forward a test request to the internet.
    def do_CONNECT(self):
        self.send_response_only(200, 'Connection established')
        self.end_headers()
        self.close_connection = False


def check_resolvers(temp):
    # Keep FlowBar's generated routing policy intact but substitute local resolvers.
    with (socketserver.UDPServer(('127.0.0.1', 0), LocalDns) as dedicated,
          socketserver.UDPServer(('127.0.0.1', 0), LocalDns) as ordinary,
          http.server.ThreadingHTTPServer(('127.0.0.1', 0), MockProxy) as proxy):
        for service in (ordinary, dedicated, proxy):
            service.queries = set()
            threading.Thread(target=service.serve_forever, args=(.05,), daemon=True).start()
        try:
            fixture = temp / 'dns-routing.yaml'
            fixture.write_text(f'''proxies:
  - {{name: mesl, type: http, server: probe.911-gt2-rs.com, port: {proxy.server_port}}}
  - {{name: other, type: http, server: ordinary.invalid, port: {proxy.server_port}}}
dns:
  nameserver: []
  nameserver-policy: {{}}
  proxy-server-nameserver:
  proxy-server-nameserver-policy: {{}}
rules: ['MATCH,REJECT']
''', encoding='utf-8')
            runtime = temp / 'dns-routing-runtime.yaml'
            render(fixture, runtime, enhanced=True)
            text = runtime.read_text(encoding='utf-8')
            assert text.count('- system') == 2
            text = text.replace('- system', f'- 127.0.0.1:{ordinary.server_address[1]}')
            for url in ('https://zone.rlose.com:39933/api-query', 'https://radar.rlose.com/api-query'):
                assert url + '#DIRECT' in text
                text = text.replace(url, f'127.0.0.1:{dedicated.server_address[1]}')
            runtime.write_text(text, encoding='utf-8')
            with (temp / 'dns-routing.log').open('wb') as log:
                process = launch(runtime, temp, log)
                try:
                    for name in ('mesl', 'other'):
                        status, result = api(f'/proxies/{name}/delay?timeout=1500&url=http%3A%2F%2F127.0.0.1%2Fprobe')
                        assert status == 200 and 'delay' in result, (name, status, result, dedicated.queries, ordinary.queries)
                    assert dedicated.queries == {'probe.911-gt2-rs.com'}, dedicated.queries
                    assert ordinary.queries == {'ordinary.invalid'}, ordinary.queries
                finally:
                    process.terminate()
                    process.wait(timeout=8)
        finally:
            for service in (ordinary, dedicated, proxy):
                service.shutdown()
    print('PASS real mihomo routed MESL and unrelated proxy lookups to separate local DNS servers')


def check_routing(temp):
    class Exit(MockProxy):
        def do_GET(self):
            self.send_response(200)
            self.end_headers()
            self.wfile.write(self.server.exit_name)

    with (http.server.ThreadingHTTPServer(('127.0.0.1', 0), Exit) as hk,
          http.server.ThreadingHTTPServer(('127.0.0.1', 0), Exit) as jp):
        for server, name in ((hk, b'HK'), (jp, b'JP')):
            server.exit_name = name
            threading.Thread(target=server.serve_forever, daemon=True).start()
        fixture = temp / 'routing-source.yaml'
        fixture.write_text(f'''proxies:
  - {{name: HK01, type: http, server: 127.0.0.1, port: {hk.server_port}}}
  - {{name: JP02, type: http, server: 127.0.0.1, port: {jp.server_port}}}
proxy-groups:
  - {{name: 节点选择, type: select, proxies: [HK01, JP02]}}
rules: ['DOMAIN,original.invalid,JP02', 'MATCH,节点选择']
''', encoding='utf-8')
        runtime = temp / 'routing-runtime.yaml'
        render(fixture, runtime, enhanced=True)
        validate(runtime, temp)
        with (temp / 'routing.log').open('wb') as log:
            process = launch(runtime, temp, log)
            try:
                def choose(service, node):
                    path = '/proxies/' + urllib.parse.quote('FB · ' + service, safe='')
                    assert api(path, 'PUT', {'name': node})[0] == 204

                choose('ChatGPT', 'FB · 地区 · 日本')
                choose('Gemini', 'JP02')
                choose('YouTube', 'JP02')
                for host, expected in [('api.openai.com', b'JP'), ('api.anthropic.com', b'HK'),
                                       ('gemini.google.com', b'JP'), ('google.com', b'HK'),
                                       ('youtubei.googleapis.com', b'JP'), ('original.invalid', b'JP'),
                                       ('other.invalid', b'HK'), ('doubleclick.net', b'HK')]:
                    result = first_request('http://' + host + '/probe')
                    assert result == (200, expected), (host, result)
                choose('ChatGPT', 'HK01')
                assert first_request('http://chatgpt.com/probe') == (200, b'HK')
                assert first_request('http://youtube.com/probe') == (200, b'JP')
            finally:
                process.terminate()
                process.wait(timeout=8)
                hk.shutdown()
                jp.shutdown()
    print('PASS enhanced routing: independent services, regional selectors, PASS and original fallback')


def check_provider_groups(temp):
    # A hidden, filtered child stays selectable inside a visible parent.
    nodes = [dict(name=name, type='socks5', server='127.0.0.1', port=9)
             for name in ('JP1', 'JP2', 'HK1')]
    (temp / 'nodes.yaml').write_text(json.dumps({'proxies': nodes}), encoding='utf-8')
    fixture = temp / 'provider-source.yaml'
    fixture.write_text('''proxies: []
proxy-providers:
  local: {type: file, path: ./nodes.yaml}
proxy-groups:
  - {name: service, type: select, proxies: [region, DIRECT]}
  - {name: region, type: select, use: [local], filter: '^JP', hidden: true}
  - {name: other, type: select, include-all-providers: true, filter: '^HK'}
rules: ['MATCH,REJECT']
''', encoding='utf-8')
    runtime = temp / 'provider-runtime.yaml'
    render(fixture, runtime, enhanced=True)
    with (temp / 'provider.log').open('wb') as log:
        process = launch(runtime, temp, log)
        try:
            groups = api('/proxies')[1]['proxies']
            assert {'JP1', 'JP2', 'HK1'} <= set(groups['FB · ChatGPT']['all'])
            assert groups['region']['hidden'] and groups['region']['all'] == ['JP1', 'JP2']
            assert groups['other']['all'] == ['HK1']
            assert api('/proxies/region', 'PUT', {'name': 'JP2'})[0] == 204
            groups = api('/proxies')[1]['proxies']
            assert groups['service']['now'] == 'region' and groups['region']['now'] == 'JP2'
        finally:
            process.terminate()
            process.wait(timeout=8)
    print('PASS file provider filters, hidden group and nested selection')


with tempfile.TemporaryDirectory(prefix='flowbar-smoke-') as temp:
    temp = Path(temp)
    os.chmod(temp, 0o700)
    # A rill/Xray profile must keep its VLESS node when mihomo cannot use
    # Mux.Cool. Check against the real core, not just the rendered YAML.
    muxcool = temp / 'muxcool.yaml'
    muxcool.write_text('''proxies:
  - name: legacy-vless
    type: vless
    server: 127.0.0.1
    port: 9
    uuid: 00000000-0000-0000-0000-000000000001
    network: ws
    smux: {enabled: true, protocol: muxcool}
proxy-groups:
  - {name: proxy, type: select, proxies: [legacy-vless]}
rules: ['MATCH,proxy']
''', encoding='utf-8')
    rejected = subprocess.run([str(CORE), '-t', '-d', str(temp), '-f', str(muxcool)],
                              capture_output=True, timeout=20)
    assert rejected.returncode != 0 and b'unknown protocol: muxcool' in rejected.stdout + rejected.stderr
    compatible = temp / 'muxcool-runtime.yaml'
    render(muxcool, compatible)
    validate(compatible, temp)
    assert 'legacy-vless' in compatible.read_text(encoding='utf-8')
    print('PASS Mux.Cool profile: original reproduces the error, rendered VLESS node accepted by mihomo')
    # Validate only. Do not attempt to connect to the example nodes or DNS upstreams.
    mesl = temp / 'mesl.yaml'
    mesl.write_text('''proxies:
  - {name: node, type: socks5, server: example.911-gt2-rs.com, port: 443}
  - {name: other, type: socks5, server: example.org, port: 443}
rules: ['MATCH,node']
''', encoding='utf-8')
    for tun in [False, True]:
        config = temp / 'mesl-runtime.yaml'
        render(mesl, config, tun)
        text = config.read_text(encoding='utf-8')
        assert 'proxy-server-nameserver-policy:' in text and '+.911-gt2-rs.com' in text
        assert '+.911-gt3-rs.com' not in text
        validate(config, temp)
    print('PASS MESL node DNS policy accepted by mihomo in both modes')
    check_resolvers(temp)
    check_provider_groups(temp)
    # A different application accepting connections must never satisfy the
    # supervisor's readiness test. Use a separate home for its session scan.
    if SYSTEM == 'Windows' or os.geteuid() != 0:
        env = dict(os.environ, HOME=str(temp), LOCALAPPDATA=str(temp))
        home = temp / {'Darwin': 'Library/Application Support/FlowBar',
                       'Windows': 'FlowBar', 'Linux': '.local/share/flowbar'}[SYSTEM]
        session = home / 'Sessions' / str(uuid.uuid4())
        session.mkdir(parents=True)
        (home / 'Data').mkdir()
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', PROXY_PORT))
            listener.listen()
            render(mesl, session / 'config.yaml')
            result = subprocess.run([str(GUI), '--user-supervise', str(os.getpid()), session.name],
                                    env=env, capture_output=True, timeout=15)
            assert result.returncode != 0
            assert json.loads((session / 'status.json').read_text())['state'] == 'failed'
            assert str(PROXY_PORT) in (session / 'core.log').read_text(encoding='utf-8')
        print('PASS supervisor rejects a proxy port already in use')
    check_routing(temp)
    # The active imported profile; FlowBar 0.5 and earlier kept a single profile.yaml.
    try:
        name = json.loads((HOME / 'settings.json').read_text(encoding='utf-8'))['profileName']
        original = HOME / 'Profiles' / f'{name}.yaml'
    except (OSError, ValueError, KeyError):
        original = HOME / 'profile.yaml'
    if not original.exists():
        original = HOME / 'profile.yaml'
    if original.exists():
        for tun in [False, True]:
            config = temp / ('tun-validation.yaml' if tun else 'runtime.yaml')
            render(original, config, tun)
            validate(config, DATA)
        print('PASS imported profile: both runtime configurations accepted by mihomo -t (no TUN activation)')
        with (temp / 'real-core.log').open('wb') as log:
            process = launch(temp / 'runtime.yaml', DATA, log)
            try:
                assert api('/version', authorized=False)[0] == 401
                current = api('/configs')[1]
                assert current['mode'] == 'rule' and current['mixed-port'] == PROXY_PORT
                assert current['tun']['enable'] is False
                assert api('/configs', 'PATCH', {'mode': 'global'})[0] == 204
                assert api('/configs')[1]['mode'] == 'global'
                assert api('/configs', 'PATCH', {'mode': 'rule'})[0] == 204
                proxies = api('/proxies')[1]['proxies']
                name, group = next((name, value) for name, value in proxies.items()
                                   if value.get('type') == 'Selector' and len(value.get('all', [])) > 1)
                path = '/proxies/' + urllib.parse.quote(name, safe='')
                choice = next(value for value in group['all'] if value != group.get('now'))
                assert api(path, 'PUT', {'name': choice})[0] == 204
                assert api(path)[1]['now'] == choice
                if group.get('now'):
                    api(path, 'PUT', {'name': group['now']})
                print('PASS authenticated control API, mode changes, node selection')
                if SYSTEM != 'Windows':
                    rss = int(subprocess.check_output(['ps', '-p', str(process.pid), '-o', 'rss=']).strip())
                    print(f'INFO imported profile core, TUN disabled, startup RSS: {rss / 1024:.1f} MiB')
            finally:
                process.terminate()
                process.wait(timeout=8)

    fixture = temp / 'fixture.yaml'
    fixture.write_text('''proxies: []
proxy-groups: []
rules:
  - DOMAIN,blocked.flowbar.invalid,REJECT
  - IP-CIDR,127.0.0.0/8,DIRECT,no-resolve
  - MATCH,DIRECT
''')
    runtime = temp / 'fixture-runtime.yaml'
    render(fixture, runtime)
    validate(runtime, temp)
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with (temp / 'loopback-core.log').open('wb') as log:
        process = launch(runtime, temp, log)
        try:
            assert first_request(f'http://127.0.0.1:{server.server_port}/probe') == (200, b'flowbar-direct-ok')
            conn = http.client.HTTPConnection('127.0.0.1', PROXY_PORT, timeout=3)
            conn.request('GET', 'http://blocked.flowbar.invalid/')
            try:
                response = conn.getresponse()
                assert response.status >= 400
                response.read()
            except (ConnectionResetError, http.client.RemoteDisconnected):
                pass
            conn.close()
            print('PASS actual HTTP proxy: DIRECT succeeds, REJECT blocks')
        finally:
            process.terminate()
            process.wait(timeout=8)
            server.shutdown()

    # Exercise the generated TUN bypass rules without activating TUN. Two
    # services share an IP; only the proxy endpoint may bypass the server rule.
    # A missing dedicated node must fall back to the proxy selector, before MATCH.
    endpoint = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    unrelated = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    for server in (endpoint, unrelated):
        threading.Thread(target=server.serve_forever, daemon=True).start()
    fixture.write_text(f'''proxies:
  - {{name: endpoint, type: ss, server: 127.0.0.1, port: {endpoint.server_port}, cipher: aes-128-gcm, password: test}}
proxy-groups:
  - {{name: proxy, type: select, proxies: [REJECT, DIRECT]}}
rules: ['IP-CIDR,127.0.0.1/32,deleted-node,no-resolve', 'MATCH,DIRECT']
''', encoding='utf-8')
    render(fixture, runtime, tun=True)
    # Keep the rendered rules, but turn off TUN and its DNS listener.
    runtime.write_text(runtime.read_text(encoding='utf-8').replace('  enable: true\n', '  enable: false\n'),
                       encoding='utf-8')
    validate(runtime, temp)
    with (temp / 'endpoint-core.log').open('wb') as log:
        process = launch(runtime, temp, log)
        try:
            assert api('/configs')[1]['tun']['enable'] is False
            assert first_request(f'http://127.0.0.1:{endpoint.server_port}/probe') == (200, b'flowbar-direct-ok')
            for server, allowed in [(endpoint, True), (unrelated, False)]:
                conn = http.client.HTTPConnection('127.0.0.1', PROXY_PORT, timeout=3)
                conn.request('GET', f'http://127.0.0.1:{server.server_port}/probe')
                try:
                    response = conn.getresponse()
                    payload = response.read()
                    if allowed:
                        assert response.status == 200 and payload == b'flowbar-direct-ok'
                    else:
                        assert response.status >= 400
                except (ConnectionResetError, http.client.RemoteDisconnected):
                    assert not allowed
                finally:
                    conn.close()
            assert api('/proxies/proxy')[1]['now'] == 'REJECT'
            assert api('/proxies/proxy', 'PUT', {'name': 'DIRECT'})[0] == 204
            conn = http.client.HTTPConnection('127.0.0.1', PROXY_PORT, timeout=3)
            conn.request('GET', f'http://127.0.0.1:{unrelated.server_port}/probe')
            response = conn.getresponse()
            assert response.status == 200 and response.read() == b'flowbar-direct-ok'
            conn.close()
            print('PASS server IP routing: endpoint bypasses, missing dedicated node follows proxy selection (REJECT then DIRECT)')
        finally:
            process.terminate()
            process.wait(timeout=8)
            for server in (endpoint, unrelated):
                server.shutdown()
                server.server_close()

print('All integration checks passed; system proxy, DNS and TUN were not changed.')
