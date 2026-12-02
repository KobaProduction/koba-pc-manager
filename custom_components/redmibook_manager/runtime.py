"""Home Assistant config entry lifecycle for a laptop connection."""

from __future__ import annotations

import asyncio
from collections.abc import Callable, Mapping
from contextlib import suppress
from typing import Any

from aiohttp import ClientSession, DummyCookieJar, Fingerprint
from homeassistant.config_entries import ConfigEntry
from homeassistant.const import CONF_HOST, CONF_PORT, CONF_TOKEN
from homeassistant.core import HomeAssistant, callback
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers.aiohttp_client import async_create_clientsession

from .client import (
    AuthenticationFailed,
    ConnectionFailed,
    Identity,
    LaptopClient,
    endpoint,
    reject_redirect,
    tls_context,
)
from .const import (
    CONF_DEVICE_NAME,
    CONF_SERVER_FINGERPRINT,
    CONF_TRUSTED_CA,
    DOMAIN,
    LEGACY_DEVICE_NAME,
)


class Runtime:
    """Share one local push client across every entity for this laptop."""

    def __init__(self, hass: HomeAssistant, session: ClientSession, client: LaptopClient) -> None:
        self.hass = hass
        self.client = client
        self._session = session
        self._listeners: set[Callable[[], None]] = set()
        self._task: asyncio.Task[None] | None = None
        self.client.on_change = self._notify

    @callback
    def subscribe(self, listener: Callable[[], None]) -> Callable[[], None]:
        """Add an event-loop listener."""
        self._listeners.add(listener)
        return lambda: self._listeners.discard(listener)

    @callback
    def _notify(self) -> None:
        for listener in tuple(self._listeners):
            listener()

    @callback
    def start(self, entry: RedmiBookEntry) -> None:
        """Start the background receive and reconnect loop."""
        self._task = entry.async_create_background_task(
            self.hass, self._listen(entry), "RedmiBook Manager local push"
        )

    async def connect(self, entry: RedmiBookEntry) -> None:
        """Connect to the configured identity and synchronize the device registry."""
        await self.client.connect(entry.unique_id)
        identity = self.client.identity
        if identity is None:
            raise ConnectionFailed("Laptop identity is unavailable")
        previous = entry.data.get(CONF_DEVICE_NAME, LEGACY_DEVICE_NAME)
        if entry.data.get(CONF_DEVICE_NAME) != identity.name:
            title = identity.name if entry.title == previous else entry.title
            self.hass.config_entries.async_update_entry(
                entry, title=title, data={**entry.data, CONF_DEVICE_NAME: identity.name}
            )
        self._sync_device(entry, identity)

    @callback
    def _sync_device(self, entry: RedmiBookEntry, identity: Identity) -> None:
        registry = dr.async_get(self.hass)
        device = registry.async_get_or_create(
            config_entry_id=entry.entry_id,
            identifiers={(DOMAIN, identity.device_id)},
            name=identity.name,
        )
        # A MAC is a hint for DHCP discovery. Never merge two registry devices by MAC.
        if identity.mac_address is not None:
            connection = (dr.CONNECTION_NETWORK_MAC, identity.mac_address)
            if connection not in device.connections and registry.async_get_device(
                connections={connection}
            ) is None:
                registry.async_update_device(device.id, merge_connections={connection})

    async def _listen(self, entry: RedmiBookEntry) -> None:
        delay = 1
        while True:
            try:
                if self.client.snapshot is None:
                    await self.connect(entry)
                    delay = 1
                await self.client.listen()
            except AuthenticationFailed:
                entry.async_start_reauth(self.hass)
                return
            except ConnectionFailed:
                pass
            finally:
                await self.client.disconnect()
            await asyncio.sleep(delay)
            delay = min(delay * 2, 30)

    async def close(self) -> None:
        """Close the connection and release its task and borrowed connector."""
        if self._task is not None:
            self._task.cancel()
            with suppress(asyncio.CancelledError):
                await self._task
            self._task = None
        await self.client.disconnect()
        self._session.detach()


RedmiBookEntry = ConfigEntry[Runtime]


async def make_runtime(hass: HomeAssistant, data: Mapping[str, Any]) -> Runtime:
    """Build a session restricted to the configured TLS endpoint."""
    url = endpoint(data[CONF_HOST], data[CONF_PORT])
    if fingerprint := data.get(CONF_SERVER_FINGERPRINT):
        tls = Fingerprint(bytes.fromhex(fingerprint))
    else:
        tls = await hass.async_add_executor_job(tls_context, data.get(CONF_TRUSTED_CA, ""))
    session = async_create_clientsession(
        hass,
        auto_cleanup=False,
        middlewares=(reject_redirect,),
        cookie_jar=DummyCookieJar(),
    )
    return Runtime(hass, session, LaptopClient(session, url, data[CONF_TOKEN], tls))
