"""Shared entities bound to the laptop's observed state and grants."""

from __future__ import annotations

from collections.abc import Callable, Iterable
from typing import Any

from homeassistant.core import callback
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.device_registry import DeviceInfo
from homeassistant.helpers.entity import Entity
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .client import CommandFailed
from .const import DOMAIN
from .runtime import RedmiBookEntry, Runtime


class RemoteEntity(Entity):
    """Observe a shared laptop snapshot."""

    _attr_should_poll = False
    _attr_has_entity_name = True

    def __init__(self, runtime: Runtime, key: str) -> None:
        self.runtime = runtime
        self.key = key
        identity = runtime.client.identity
        if identity is None:
            raise RuntimeError("A laptop identity is required before adding entities")
        self._attr_unique_id = f"{identity.device_id}-{key}"
        self._attr_translation_key = key

    @property
    def device_info(self) -> DeviceInfo | None:
        identity = self.runtime.client.identity
        if identity is None:
            return None
        return DeviceInfo(
            identifiers={(DOMAIN, identity.device_id)},
            name=identity.name,
            manufacturer="Koba Production",
            model=identity.model or "Koba PC Manager",
        )

    @property
    def available(self) -> bool:
        return self.runtime.client.snapshot is not None and self.supported

    @property
    def supported(self) -> bool:
        return self.can_control(self.key)

    def can_control(self, capability: str, grant: str = "control") -> bool:
        snapshot = self.runtime.client.snapshot
        return (
            snapshot is not None
            and snapshot.access.get("enabled") is True
            and snapshot.access.get("read") is True
            and snapshot.capabilities.get(capability) is True
            and snapshot.access.get("control") is True
            and snapshot.access.get(grant) is True
        )

    def can_read(self, field: str) -> bool:
        snapshot = self.runtime.client.snapshot
        if not snapshot or snapshot.access.get("enabled") is not True or snapshot.access.get("read") is not True:
            return False
        fields = snapshot.capabilities.get("telemetry")
        return isinstance(fields, list) and field in fields

    def observed(self, field: str) -> Any:
        snapshot = self.runtime.client.snapshot
        if snapshot is None:
            return None
        metadata = snapshot.data.get("_observations", {})
        observation = metadata.get(field) if isinstance(metadata, dict) else None
        if not isinstance(observation, dict) or observation.get("available") is not True:
            return None
        return snapshot.data.get(field)

    async def async_added_to_hass(self) -> None:
        await super().async_added_to_hass()
        self.async_on_remove(self.runtime.subscribe(self.async_write_ha_state))

    async def request(self, capability: str, action: str, grant: str = "control", **parameters: Any) -> None:
        if not self.can_control(capability, grant):
            raise HomeAssistantError(translation_domain=DOMAIN, translation_key="denied")
        try:
            await self.runtime.client.command(action, **parameters)
        except CommandFailed as err:
            key = {
                "denied": "denied",
                "unsupported": "unavailable",
                "unavailable": "unavailable",
                "busy": "busy",
                "timed_out": "unknown_outcome",
                "unknown_outcome": "unknown_outcome",
            }.get(err.status, "command_failed")
            raise HomeAssistantError(translation_domain=DOMAIN, translation_key=key) from err


@callback
def add_supported(
    entry: RedmiBookEntry,
    add_entities: AddConfigEntryEntitiesCallback,
    factory: Callable[[], Iterable[RemoteEntity]],
) -> None:
    """Add each supported entity once, including after a capability probe."""
    candidates = tuple(factory())
    added: set[str] = set()

    @callback
    def refresh() -> None:
        new = [entity for entity in candidates if entity.key not in added and entity.supported]
        if new:
            added.update(entity.key for entity in new)
            add_entities(new)

    entry.async_on_unload(entry.runtime_data.subscribe(refresh))
    refresh()
