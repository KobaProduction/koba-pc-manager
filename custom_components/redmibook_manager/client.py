"""Bounded local WebSocket client for the RedmiBook Manager v1 protocol."""

from __future__ import annotations

import asyncio
from collections.abc import Awaitable, Callable
from contextlib import suppress
from dataclasses import dataclass
from ipaddress import ip_address
import json
import re
import ssl
from typing import Any
from uuid import uuid4

from aiohttp import (
    ClientError,
    ClientRequest,
    ClientResponse,
    ClientSession,
    ClientWebSocketResponse,
    Fingerprint,
    ServerFingerprintMismatch,
    WSCloseCode,
    WSMsgType,
)
from yarl import URL

PROTOCOL = 1
MAX_FRAME = 64 * 1024
HANDSHAKE_TIMEOUT = 8
COMMAND_TIMEOUT = 12
PRESET_TIMEOUT = 47
DEVICE_ID = re.compile(r"[A-Za-z0-9_-]{1,128}")
PAIRING_TOKEN = re.compile(r"[A-Za-z0-9_-]{43}")
DNS_LABEL = re.compile(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?")
MAC_ADDRESS = re.compile(r"(?:[0-9a-f]{2}:){5}[0-9a-f]{2}")


class ConnectionFailed(Exception):
    """No authenticated local connection is available."""


class AuthenticationFailed(ConnectionFailed):
    """The credential or its read grant was rejected."""


class InvalidProtocol(ConnectionFailed):
    """The peer did not implement the expected protocol."""


class CommandFailed(Exception):
    """A command failed or its outcome cannot be observed."""

    def __init__(self, status: str) -> None:
        super().__init__(status)
        self.status = status


@dataclass(frozen=True)
class Identity:
    """Stable laptop identity, independent of session restarts."""

    device_id: str
    name: str
    mac_address: str | None = None
    model: str | None = None


@dataclass(frozen=True)
class Snapshot:
    """Complete observed state, capabilities and access at one revision."""

    epoch: str
    revision: int
    data: dict[str, Any]
    capabilities: dict[str, Any]
    access: dict[str, Any]

    @classmethod
    def from_frame(cls, frame: dict[str, Any]) -> Snapshot:
        epoch, revision = frame.get("epoch"), frame.get("revision")
        data = frame.get("data")
        capabilities, access = frame.get("capabilities"), frame.get("access")
        if not (
            isinstance(epoch, str)
            and 0 < len(epoch) <= 128
            and type(revision) is int
            and 0 <= revision < 2**63
            and isinstance(data, dict)
            and isinstance(capabilities, dict)
            and isinstance(access, dict)
        ):
            raise InvalidProtocol("Invalid state envelope")
        return cls(epoch, revision, data, capabilities, access)


def endpoint(host: str, port: int) -> URL:
    """Build a WSS URL from a bare host and port."""
    host = host.strip()
    if host.startswith("[") and host.endswith("]"):
        host = host[1:-1]
    try:
        if "%" in host:
            raise ValueError
        host = str(ip_address(host))
    except ValueError:
        host = host.encode("idna").decode("ascii").lower()
        if len(host) > 253 or not all(
            DNS_LABEL.fullmatch(label) for label in host.split(".")
        ):
            raise ValueError("Invalid host") from None
    if not 1 <= port <= 65535:
        raise ValueError("Invalid port")
    return URL.build(scheme="wss", host=host, port=port, path="/redmibook/v1")


def tls_context(trusted_ca: str) -> ssl.SSLContext:
    """Add the supplied CA to normal TLS verification."""
    context = ssl.create_default_context()
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    if trusted_ca:
        if len(trusted_ca) > MAX_FRAME:
            raise ValueError("CA certificate too large")
        context.load_verify_locations(cadata=trusted_ca)
    return context


async def reject_redirect(
    request: ClientRequest, handler: Callable[[ClientRequest], Awaitable[ClientResponse]]
) -> ClientResponse:
    """Only send credentials to the configured endpoint."""
    response = await handler(request)
    if 300 <= response.status < 400:
        response.release()
        raise ConnectionFailed("Redirection is disabled")
    return response


async def _frame(socket: ClientWebSocketResponse, *, pairing: bool = False) -> dict[str, Any]:
    try:
        message = await socket.receive()
    except (ClientError, OSError, TimeoutError) as err:
        raise ConnectionFailed("Connection lost") from err
    if pairing and message.type is WSMsgType.CLOSE and message.data == WSCloseCode.POLICY_VIOLATION:
        raise AuthenticationFailed
    if message.type is not WSMsgType.TEXT:
        raise ConnectionFailed("Connection closed")
    try:
        frame = json.loads(message.data)
    except (ValueError, RecursionError):
        raise InvalidProtocol("Invalid JSON") from None
    if not isinstance(frame, dict):
        raise InvalidProtocol("Invalid envelope")
    return frame


async def _subscribe(socket: ClientWebSocketResponse) -> Snapshot:
    request_id = uuid4().hex
    await socket.send_json({"type": "subscribe", "id": request_id})
    reply = await _frame(socket)
    if reply.get("id") != request_id or reply.get("type") != "state":
        raise InvalidProtocol("Missing initial state")
    return Snapshot.from_frame(reply)


def _identity(frame: dict[str, Any], reply_type: str, expected_id: str | None) -> Identity:
    device_id, name = frame.get("device_id"), frame.get("name")
    if not (
        frame.get("type") == reply_type
        and type(frame.get("protocol")) is int
        and frame.get("protocol") == PROTOCOL
        and isinstance(device_id, str)
        and DEVICE_ID.fullmatch(device_id)
        and isinstance(name, str)
        and 0 < len(name) <= 128
    ):
        raise InvalidProtocol("Invalid device identity")
    if expected_id is not None and device_id != expected_id:
        raise InvalidProtocol("Unexpected device identity")
    raw_mac = frame.get("mac_address")
    mac = raw_mac.lower().replace("-", ":") if isinstance(raw_mac, str) else ""
    if not MAC_ADDRESS.fullmatch(mac) or mac == "00:00:00:00:00:00" or int(mac[:2], 16) & 1:
        mac = None
    raw_model = frame.get("model")
    model = raw_model.strip() if isinstance(raw_model, str) and len(raw_model) <= 128 else ""
    return Identity(device_id, name, mac, model or None)


class LaptopClient:
    """Own one authenticated subscription and serialize commands on its connection."""

    def __init__(
        self, session: ClientSession, url: URL, token: str, tls: ssl.SSLContext | Fingerprint
    ) -> None:
        self._session = session
        self._url = url
        self._token = token
        self._tls = tls
        self._socket: ClientWebSocketResponse | None = None
        self._pending: tuple[str, asyncio.Future[str]] | None = None
        self._queued_preset: asyncio.Future[str] | None = None
        self.identity: Identity | None = None
        self.snapshot: Snapshot | None = None
        self.on_change: Callable[[], None] = lambda: None

    async def connect(self, expected_id: str | None = None) -> None:
        """Authenticate and acquire an initial snapshot before exposing the device."""
        try:
            async with asyncio.timeout(HANDSHAKE_TIMEOUT):
                await self._connect(expected_id)
        except ServerFingerprintMismatch as err:
            await self.disconnect()
            raise AuthenticationFailed("Laptop certificate changed") from err
        except (TimeoutError, ClientError, OSError) as err:
            await self.disconnect()
            raise ConnectionFailed("Could not reach laptop") from err
        except (ConnectionFailed, asyncio.CancelledError):
            await self.disconnect()
            raise

    async def pair(self, code: str, expected_id: str | None = None) -> tuple[Identity, str]:
        """Exchange a one-time code over TLS for a persistent access credential."""
        if not isinstance(self._tls, Fingerprint) or not PAIRING_TOKEN.fullmatch(code):
            raise AuthenticationFailed
        url = self._url.with_path("/redmibook/v1/pair")
        try:
            async with asyncio.timeout(HANDSHAKE_TIMEOUT), self._session.ws_connect(
                url, ssl=self._tls, max_msg_size=MAX_FRAME
            ) as socket:
                await socket.send_json(
                    {"type": "pair", "protocol": PROTOCOL, "device_id": expected_id or "",
                     "code": code}
                )
                frame = await _frame(socket, pairing=True)
        except ServerFingerprintMismatch as err:
            raise AuthenticationFailed("Laptop certificate changed") from err
        except (TimeoutError, ClientError, OSError) as err:
            raise ConnectionFailed("Pairing is unavailable") from err
        identity = _identity(frame, "pair_ok", expected_id)
        token = frame.get("token")
        if not isinstance(token, str) or not PAIRING_TOKEN.fullmatch(token) or token == code:
            raise InvalidProtocol("Invalid pairing reply")
        return identity, token

    async def _connect(self, expected_id: str | None) -> None:
        socket = await self._session.ws_connect(
            self._url, ssl=self._tls, heartbeat=20, max_msg_size=MAX_FRAME
        )
        self._socket = socket
        await socket.send_json(
            {"type": "auth", "protocol": PROTOCOL, "token": self._token}
        )
        frame = await _frame(socket)
        if frame.get("type") in ("auth_error", "auth_denied"):
            raise AuthenticationFailed("Laptop rejected the saved credential")
        identity = _identity(frame, "auth_ok", expected_id)
        snapshot = await _subscribe(socket)
        self.identity = identity
        self.snapshot = snapshot
        self.on_change()

    async def listen(self) -> None:
        """Process push observations and correlate terminal command results."""
        socket = self._socket
        if socket is None:
            raise ConnectionFailed("Laptop is offline")
        while True:
            frame = await _frame(socket)
            if frame.get("type") == "result":
                self._finish_command(frame)
            elif frame.get("type") == "state":
                self._update_snapshot(Snapshot.from_frame(frame))

    def _update_snapshot(self, snapshot: Snapshot) -> None:
        previous = self.snapshot
        if previous is not None and previous.epoch != snapshot.epoch:
            # Reconnect to authenticate the new session and obtain a fresh snapshot.
            raise ConnectionFailed("Laptop session changed")
        if previous is None or snapshot.revision > previous.revision:
            # Each frame is a complete snapshot, so a skipped revision is safe.
            self.snapshot = snapshot
            self.on_change()

    def _finish_command(self, frame: dict[str, Any]) -> None:
        pending = self._pending
        if pending is None or frame.get("id") != pending[0] or pending[1].done():
            return
        status = frame.get("status")
        pending[1].set_result(status if isinstance(status, str) else "unknown_outcome")

    async def command(self, action: str, **parameters: Any) -> None:
        """Submit an action once. A timeout never implies native cancellation."""
        socket = self._socket
        if socket is None or socket.closed or self.snapshot is None:
            raise CommandFailed("unavailable")
        if self._queued_preset is not None:
            raise CommandFailed("busy")
        if self._pending is not None:
            if action != "preset.apply":
                raise CommandFailed("busy")
            await self._wait_for_preset_turn(socket)
        request_id = uuid4().hex
        reply: asyncio.Future[str] = asyncio.get_running_loop().create_future()
        self._pending = (request_id, reply)
        status = "unknown_outcome"
        try:
            async with asyncio.timeout(PRESET_TIMEOUT if action == "preset.apply" else COMMAND_TIMEOUT):
                await socket.send_json(
                    {
                        "type": "command",
                        "id": request_id,
                        "command": {"action": action, "parameters": parameters},
                    }
                )
                status = await reply
        except (TimeoutError, ClientError, OSError):
            raise CommandFailed("unknown_outcome") from None
        finally:
            if self._pending is not None and self._pending[1] is reply:
                self._pending = None
                queued = self._queued_preset
                if queued is not None and not queued.done():
                    queued.set_result(status)
        if status not in ("accepted", "confirmed"):
            raise CommandFailed(status)

    async def _wait_for_preset_turn(self, socket: ClientWebSocketResponse) -> None:
        queued: asyncio.Future[str] = asyncio.get_running_loop().create_future()
        self._queued_preset = queued
        try:
            async with asyncio.timeout(PRESET_TIMEOUT):
                previous = await queued
            if self._socket is not socket or socket.closed or self.snapshot is None:
                raise CommandFailed("unavailable")
            if previous in ("unknown_outcome", "timed_out"):
                raise CommandFailed("unknown_outcome")
        except TimeoutError:
            raise CommandFailed("busy") from None
        finally:
            self._queued_preset = None

    async def disconnect(self) -> None:
        """Clear availability and finish any pending client wait without replay."""
        socket, self._socket = self._socket, None
        if self._pending is not None and not self._pending[1].done():
            self._pending[1].set_result("unknown_outcome")
        if self.snapshot is not None:
            self.snapshot = None
            self.on_change()
        if socket is not None:
            with suppress(TimeoutError, ClientError, OSError):
                async with asyncio.timeout(2):
                    await socket.close()
