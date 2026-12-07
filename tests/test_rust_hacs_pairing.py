"""Exercise the installed Rust host with the project's Home Assistant WSS client."""

import argparse
import asyncio
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from aiohttp import ClientSession, Fingerprint
from yarl import URL

HOST = URL('wss://127.0.0.1:29171/redmibook/v1')
module = Path(__file__).resolve().parents[1] / 'custom_components/redmibook_manager/client.py'
spec = spec_from_file_location('koba_acceptance_hacs_client', module)
assert spec is not None and spec.loader is not None
HACS = module_from_spec(spec)
sys.modules[spec.name] = HACS
spec.loader.exec_module(HACS)


async def admin(endpoint, identity, op):
    reader, writer = await asyncio.open_unix_connection(endpoint)
    request = {'schema': 1, 'version': identity['version'], 'build': identity['build'], 'op': op}
    writer.write(json.dumps(request).encode() + b'\n')
    await writer.drain()
    reply = json.loads(await reader.readline())
    return reader, writer, reply


async def request(endpoint, identity, op):
    _, writer, reply = await admin(endpoint, identity, op)
    writer.close()
    await writer.wait_closed()
    return reply


def key(reply):
    assert reply['error'] is None, reply['error']
    marker, secret, fingerprint = reply['issuedCredential'].split('.')
    assert marker == 'rmb2'
    return secret, Fingerprint(bytes.fromhex(fingerprint))


async def expect_denied(code, tls):
    async with ClientSession() as session:
        client = HACS.LaptopClient(session, HOST, '', tls)
        try:
            await client.pair(code)
        except HACS.ConnectionFailed:
            return
        raise AssertionError('The laptop accepted an expired pairing interval')


async def wait_ready(endpoint, identity):
    for _ in range(100):
        try:
            reply = await request(endpoint, identity, 'read')
            if reply['state']['homeAssistantReady']:
                return
        except (OSError, ValueError):
            pass
        await asyncio.sleep(.075)
    raise TimeoutError('no Home Assistant listener')


async def check(base, binaries):
    identity = json.loads((binaries / 'build-identity.json').read_text(encoding='utf-8'))
    data = base / 'data'
    settings = data / 'Koba Production' / 'Redmibook Manager' / 'settings.json'
    settings.parent.mkdir(parents=True, mode=0o700)
    settings.write_text(json.dumps({'schema': 1, 'revision': 1, 'ui': {
        'homeAssistant': {'enabled': True, 'port': 29171, 'read': True},
        'trayAutostart': False,
    }}), encoding='utf-8')
    runtime = base / 'run'
    runtime.mkdir(mode=0o700)
    endpoint = runtime / 'koba-pc-manager' / 'koba-pc.session.Integration.v1'
    env = dict(os.environ, XDG_DATA_HOME=str(data), XDG_RUNTIME_DIR=str(runtime))
    process = await asyncio.create_subprocess_exec(binaries / 'koba-session', '--resident', env=env)
    try:
        await wait_ready(endpoint, identity)

        assert (await request(endpoint, identity, 'pairingCode'))['error'] == 'pairing-closed'
        released, first, _ = await admin(endpoint, identity, 'holdPairing')
        old, tls = key(await request(endpoint, identity, 'pairingCode'))
        first.write_eof()
        assert await released.read() == b''
        first.close()
        await first.wait_closed()
        assert (await request(endpoint, identity, 'pairingCode'))['error'] == 'pairing-closed'
        await expect_denied(old, tls)
        _, second, _ = await admin(endpoint, identity, 'holdPairing')
        try:
            await expect_denied(old, tls)
            current, current_tls = key(await request(endpoint, identity, 'pairingCode'))
            async with ClientSession() as session:
                client = HACS.LaptopClient(session, HOST, '', current_tls)
                device, token = await client.pair(current)
                assert device.device_id
                saved = json.loads(settings.read_text(encoding='utf-8'))
                assert saved['ui']['homeAssistant']['token_digest'] == sha256(token.encode()).hexdigest()
                process.kill()
                await process.wait()
            second.close()
            await second.wait_closed()
            process = await asyncio.create_subprocess_exec(binaries / 'koba-session', '--resident', env=env)
            await wait_ready(endpoint, identity)
            async with ClientSession() as session:
                client = HACS.LaptopClient(session, HOST, token, current_tls)
                await client.connect(device.device_id)
                async with asyncio.timeout(12):
                    await expect_observations(client)
                await client.disconnect()
            print('HACS confirmed durable access, reuse after a forced restart, and current observations.')
        finally:
            second.close()
    finally:
        if process.returncode is None:
            process.terminate()
            try:
                await asyncio.wait_for(process.wait(), 5)
            except TimeoutError:
                process.kill()
                await process.wait()


async def expect_observations(client):
    observed = asyncio.Event()

    def memory_ready():
        snapshot = client.snapshot
        if snapshot is not None and type(snapshot.data.get('memory_total_bytes')) is int:
            observed.set()

    client.on_change = memory_ready
    memory_ready()
    stream = asyncio.create_task(client.listen())
    try:
        await observed.wait()
        data = client.snapshot.data
        metadata = data['_observations']
        assert 0 <= data['memory_used_bytes'] <= data['memory_total_bytes']
        assert metadata['memory_total_bytes']['available'] is True
        assert metadata['memory_used_bytes']['available'] is True
        # WSL may have no battery. The client must still distinguish missing data.
        assert metadata['battery_percent']['available'] is (data['battery_percent'] is not None)
    finally:
        stream.cancel()
        await asyncio.gather(stream, return_exceptions=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin-directory', type=Path, default=Path('/usr/lib/koba-pc-manager'))
    args = parser.parse_args()
    with TemporaryDirectory(prefix='koba-pair-') as scratch:
        asyncio.run(asyncio.wait_for(check(Path(scratch), args.bin_directory.resolve()), 35))
