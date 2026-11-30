"""Separate firmware and OS power selectors."""

from homeassistant.components.select import SelectEntity
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .const import DOMAIN
from .entity import RemoteEntity, add_supported
from .runtime import RedmiBookEntry

PARALLEL_UPDATES = 0
PROFILES = ("quiet", "balanced", "performance")


async def async_setup_entry(
    hass: HomeAssistant, entry: RedmiBookEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    add_supported(
        entry,
        async_add_entities,
        lambda: (
            FirmwareProfile(entry.runtime_data, "firmware_profile"),
            PowerScheme(entry.runtime_data, "power_scheme"),
        ),
    )


class FirmwareProfile(RemoteEntity, SelectEntity):
    """Qualified RedmiBook firmware profile."""

    _attr_options = list(PROFILES)
    _attr_icon = "mdi:speedometer"

    @property
    def current_option(self) -> str | None:
        value = self.observed("firmware_profile")
        return value if value in PROFILES else None

    async def async_select_option(self, option: str) -> None:
        if option not in PROFILES:
            raise HomeAssistantError(translation_domain=DOMAIN, translation_key="invalid_option")
        await self.request(self.key, "firmware_profile.set", profile=option)


class PowerScheme(RemoteEntity, SelectEntity):
    """Power plan identifiers observed from the operating system."""

    _attr_icon = "mdi:lightning-bolt"

    @property
    def supported(self) -> bool:
        return self.can_control(self.key) and bool(self.options)

    @property
    def options(self) -> list[str]:
        return list(self._schemes().values())

    def _schemes(self) -> dict[str, str]:
        snapshot = self.runtime.client.snapshot
        if snapshot is None:
            return {}
        schemes = snapshot.capabilities.get("power_schemes")
        if not isinstance(schemes, list):
            return {}
        names = snapshot.capabilities.get("power_scheme_names", {})
        names = names if isinstance(names, dict) else {}
        labels = {}
        for scheme in schemes:
            if not isinstance(scheme, str) or not 1 <= len(scheme) <= 128:
                continue
            name = names.get(scheme)
            labels[scheme] = name if isinstance(name, str) and 1 <= len(name) <= 128 else scheme
        # Duplicate display names still need distinct identities in a SelectEntity.
        if len(set(labels.values())) != len(labels):
            return {scheme: f"{name} ({scheme})" for scheme, name in labels.items()}
        return labels

    @property
    def current_option(self) -> str | None:
        value = self.observed("power_scheme")
        return self._schemes().get(value) if isinstance(value, str) else None

    async def async_select_option(self, option: str) -> None:
        for scheme, name in self._schemes().items():
            if name == option:
                await self.request(self.key, "power_scheme.set", id=scheme)
                return
        raise HomeAssistantError(translation_domain=DOMAIN, translation_key="invalid_option")
