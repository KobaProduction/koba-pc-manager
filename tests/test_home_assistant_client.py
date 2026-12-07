"""Local WSS contract tests for the HACS client. Requires aiohttp and cryptography."""

import asyncio
from contextlib import suppress
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
from ipaddress import ip_address
from pathlib import Path
import ssl
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from aiohttp import ClientSession, Fingerprint, web, WSCloseCode
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.x509.oid import NameOID


MODULE_PATH = (
    Path(__file__).resolve().parents[1] / "custom_components" / "redmibook_manager" / "client.py"
)
SPEC = spec_from_file_location("redmibook_test_client", MODULE_PATH)
assert SPEC is not None and SPEC.loader is not None
CLIENT = module_from_spec(SPEC)
sys.modules[SPEC.name] = CLIENT
SPEC.loader.exec_module(CLIENT)
TOKEN = "a" * 43
PAIRING_CODE = "b" * 43


def certificate(directory):
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "RedmiBook test")])
    now = datetime.now(timezone.utc)
    cert = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - timedelta(minutes=1))
        .not_valid_after(now + timedelta(days=1))
        .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
        .add_extension(x509.SubjectAlternativeName([x509.IPAddress(ip_address("127.0.0.1"))]), False)
        .sign(key, hashes.SHA256())
    )
    pem = cert.public_bytes(serialization.Encoding.PEM)
    cert_path = Path(directory) / "cert.pem"
    cert_path.write_bytes(pem)
    key_path = Path(directory) / "key.pem"
    key_path.write_bytes(key.private_bytes(
        serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()
    ))
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert_path, key_path)
    return context, pem.decode("ascii")


def observed_state(revision, volume, **extra):
    return {
        "type": "state",
        "epoch": "test-run",
        "revision": revision,
        "data": {"volume": volume},
        "capabilities": {"volume": True},
        "access": {"enabled": True, "read": True, "control": True},
        **extra,
    }


class WssClientTest(unittest.IsolatedAsyncioTestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = TemporaryDirectory()
        cls.addClassCleanup(cls.temp.cleanup)
        cls.tls, cls.trusted_ca = certificate(cls.temp.name)

    async def asyncSetUp(self):
        self.requests = []
        self.command_arrived = asyncio.Event()
        self.socket = None
        self.result = "confirmed"
        self.redirect = False
        self.redirect_received = False
        self.pair_requests = []
        self.interrupt_handshake = False
        app = web.Application()
        app.router.add_get("/redmibook/v1", self._serve)
        app.router.add_get("/redmibook/v1/pair", self._pair)
        app.router.add_get("/unexpected", self._unexpected)
        runner = web.AppRunner(app)
        await runner.setup()
        self.addAsyncCleanup(runner.cleanup)
        # Bind to loopback only. This listener has no access to the laptop.
        site = web.TCPSite(runner, "127.0.0.1", 0, ssl_context=self.tls)
        await site.start()
        self.url = CLIENT.endpoint("127.0.0.1", runner.addresses[0][1])
        self.session = ClientSession(middlewares=(CLIENT.reject_redirect,))
        self.addAsyncCleanup(self.session.close)

    async def _unexpected(self, request):
        self.redirect_received = True
        return web.Response(status=200)

    async def _pair(self, request):
        socket = web.WebSocketResponse()
        await socket.prepare(request)
        frame = await socket.receive_json()
        self.pair_requests.append(frame)
        if frame.get("device_id") != "test-device" or frame.get("code") != PAIRING_CODE:
            await socket.close(code=WSCloseCode.POLICY_VIOLATION)
            return socket
        await socket.send_json({
            "type": "pair_ok", "protocol": 1, "device_id": "test-device",
            "name": "RedmiBook", "token": TOKEN,
        })
        await socket.close()
        return socket

    async def _serve(self, request):
        if self.redirect:
            raise web.HTTPFound("/unexpected")
        socket = web.WebSocketResponse()
        await socket.prepare(request)
        self.socket = socket
        auth = await socket.receive_json()
        if auth != {"type": "auth", "protocol": 1, "token": TOKEN}:
            await socket.send_json({"type": "auth_error", "status": "denied"})
            await socket.close()
            return socket
        if self.interrupt_handshake:
            self.interrupt_handshake = False
            await socket.close(code=WSCloseCode.POLICY_VIOLATION)
            return socket
        await socket.send_json({
            "type": "auth_ok", "protocol": 1, "device_id": "test-device", "name": "RedmiBook",
            "mac_address": "02:00:00:12:34:AB",
        })
        first = await socket.receive()
        if first.type.name != "TEXT":
            return socket
        message = first.json()
        if message.get("type") != "subscribe":
            await socket.close()
            return socket
        await socket.send_json(observed_state(1, 50, id=message["id"]))
        async for frame in socket:
            request = frame.json()
            self.requests.append(request)
            self.command_arrived.set()
            if self.result is not None:
                await socket.send_json({"type": "result", "id": "unrelated", "status": "denied"})
                await socket.send_json({"type": "result", "id": request["id"], "status": self.result})
        return socket

    def _client(self, token=TOKEN, trusted=True):
        tls = CLIENT.tls_context(self.trusted_ca if trusted else "")
        client = CLIENT.LaptopClient(self.session, self.url, token, tls)
        self.addAsyncCleanup(client.disconnect)
        return client

    async def test_push_command_correlation_and_readback(self):
        client = self._client()
        await client.connect("test-device")
        self.assertEqual(client.identity.mac_address, "02:00:00:12:34:ab")
        task = asyncio.create_task(client.listen())
        try:
            await client.command("volume.set", percent=60)
            self.assertEqual(
                self.requests[0]["command"],
                {"action": "volume.set", "parameters": {"percent": 60}},
            )
            self.assertEqual(client.snapshot.data["volume"], 50)
            updated = asyncio.Event()
            client.on_change = updated.set
            await self.socket.send_json(observed_state(3, 60))
            await asyncio.wait_for(updated.wait(), 1)
            await self.socket.send_json(observed_state(2, 10))
            # A subsequent command result is ordered after the stale push.
            await client.command("media.pause")
            self.assertEqual(client.snapshot.data["volume"], 60)
        finally:
            task.cancel()
            with suppress(asyncio.CancelledError):
                await task

    async def test_rapid_presets_are_serialized_while_observations_flow(self):
        client = self._client()
        self.result = None
        await client.connect("test-device")
        observed = asyncio.Event()
        client.on_change = observed.set
        listener = asyncio.create_task(client.listen())
        try:
            async with asyncio.timeout(3), asyncio.TaskGroup() as tasks:
                minimum = tasks.create_task(client.command("preset.apply", id="starter-power/economy"))
                await self.command_arrived.wait()
                self.command_arrived.clear()
                main = tasks.create_task(client.command("preset.apply", id="starter-power/balanced"))
                await self.socket.send_json(observed_state(2, 60))
                await observed.wait()
                self.assertEqual(len(self.requests), 1)
                self.assertFalse(main.done())
                with self.assertRaises(CLIENT.CommandFailed) as overflow:
                    await client.command("preset.apply", id="starter-power/maximum")
                self.assertEqual(overflow.exception.status, "busy")
                await self.socket.send_json({
                    "type": "result", "id": self.requests[0]["id"], "status": "confirmed",
                })
                await minimum
                await self.command_arrived.wait()
                self.assertEqual(self.requests[1]["command"], {
                    "action": "preset.apply", "parameters": {"id": "starter-power/balanced"},
                })
                await self.socket.send_json({
                    "type": "result", "id": self.requests[1]["id"], "status": "confirmed",
                })
                await main
        finally:
            listener.cancel()
            with suppress(asyncio.CancelledError):
                await listener

    async def test_queued_preset_is_discarded_after_an_unknown_result(self):
        client = self._client()
        self.result = None
        await client.connect("test-device")
        observed = asyncio.Event()
        client.on_change = observed.set
        listener = asyncio.create_task(client.listen())

        async def attempt(profile):
            with self.assertRaises(CLIENT.CommandFailed) as result:
                await client.command("preset.apply", id=profile)
            return result.exception.status

        try:
            async with asyncio.timeout(3), asyncio.TaskGroup() as tasks:
                minimum = tasks.create_task(attempt("starter-power/economy"))
                await self.command_arrived.wait()
                main = tasks.create_task(attempt("starter-power/balanced"))
                await self.socket.send_json(observed_state(2, 60))
                await observed.wait()
                await self.socket.send_json({
                    "type": "result", "id": self.requests[0]["id"], "status": "unknown_outcome",
                })
                self.assertEqual(await minimum, "unknown_outcome")
                self.assertEqual(await main, "unknown_outcome")
                self.assertEqual(len(self.requests), 1)
        finally:
            listener.cancel()
            with suppress(asyncio.CancelledError):
                await listener

    async def test_authentication_and_device_identity_are_required(self):
        rejected = self._client(token="b" * 43)
        with self.assertRaises(CLIENT.AuthenticationFailed):
            await rejected.connect()
        wrong_device = self._client()
        with self.assertRaises(CLIENT.InvalidProtocol):
            await wrong_device.connect("another-laptop")
        self.assertIsNone(wrong_device.snapshot)

    async def test_policy_close_reconnects_with_the_saved_credential(self):
        client = self._client()
        self.interrupt_handshake = True
        with self.assertRaises(CLIENT.ConnectionFailed) as handshake:
            await client.connect("test-device")
        self.assertNotIsInstance(handshake.exception, CLIENT.AuthenticationFailed)
        await client.connect("test-device")

        closing = asyncio.create_task(self.socket.close(code=WSCloseCode.POLICY_VIOLATION))
        try:
            with self.assertRaises(CLIENT.ConnectionFailed) as stream:
                await asyncio.wait_for(client.listen(), 2)
            self.assertNotIsInstance(stream.exception, CLIENT.AuthenticationFailed)
        finally:
            await client.disconnect()
            await closing

        await client.connect("test-device")
        self.assertEqual(client.snapshot.data["volume"], 50)

    async def test_reject_untrusted_certificate_and_redirect(self):
        with self.assertRaises(CLIENT.ConnectionFailed):
            await self._client(trusted=False).connect()
        self.assertIsNone(self.socket)
        self.redirect = True
        with self.assertRaises(CLIENT.ConnectionFailed):
            await self._client().connect()
        self.assertFalse(self.redirect_received)

    async def test_pairing_pins_the_certificate_before_authentication(self):
        wrong = CLIENT.LaptopClient(self.session, self.url, TOKEN, Fingerprint(b"\x01" * 32))
        self.addAsyncCleanup(wrong.disconnect)
        with self.assertRaises(CLIENT.AuthenticationFailed):
            await wrong.connect()
        self.assertIsNone(self.socket)
        der = ssl.PEM_cert_to_DER_cert(self.trusted_ca)
        paired = CLIENT.LaptopClient(self.session, self.url, TOKEN, Fingerprint(sha256(der).digest()))
        self.addAsyncCleanup(paired.disconnect)
        await paired.connect("test-device")
        self.assertEqual(paired.snapshot.data["volume"], 50)

    async def test_one_time_code_is_exchanged_only_after_verifying_tls(self):
        wrong = CLIENT.LaptopClient(self.session, self.url, "", Fingerprint(b"\x01" * 32))
        with self.assertRaises(CLIENT.AuthenticationFailed):
            await wrong.pair(PAIRING_CODE, "test-device")
        self.assertEqual(self.pair_requests, [])
        der = ssl.PEM_cert_to_DER_cert(self.trusted_ca)
        client = CLIENT.LaptopClient(self.session, self.url, "", Fingerprint(sha256(der).digest()))
        identity, token = await client.pair(PAIRING_CODE, "test-device")
        self.assertEqual(identity.device_id, "test-device")
        self.assertEqual(token, TOKEN)
        self.assertEqual(self.pair_requests, [{
            "type": "pair", "protocol": 1, "device_id": "test-device", "code": PAIRING_CODE,
        }])
        await self._client(token=token).connect("test-device")

    async def test_timed_out_action_is_not_replayed(self):
        self.result = None
        client = self._client()
        await client.connect()
        task = asyncio.create_task(client.listen())
        try:
            with patch.object(CLIENT, "COMMAND_TIMEOUT", 0.1):
                with self.assertRaises(CLIENT.CommandFailed) as failure:
                    await client.command("session.lock")
            self.assertEqual(failure.exception.status, "unknown_outcome")
            self.assertEqual(len(self.requests), 1)
            await client.disconnect()
            await client.connect("test-device")
            self.assertEqual(len(self.requests), 1)
        finally:
            task.cancel()
            with suppress(asyncio.CancelledError, CLIENT.ConnectionFailed):
                await task


if __name__ == "__main__":
    unittest.main()
