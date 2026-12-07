"""Separate firmware and OS power selectors."""

from collections import Counter

from homeassistant.components.select import SelectEntity
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .const import DOMAIN
from .entity import RemoteEntity, add_supported
from .runtime import RedmiBookEntry

PARALLEL_UPDATES = 0
PROFILES = ("quiet", "balanced", "performance")
CHARGE_LIMITS = {"80%": 80, "100%": 100}
PRESET_TITLES = {2: "economy", 3: "performance", 4: "balanced"}


async def async_setup_entry(
    hass: HomeAssistant, entry: RedmiBookEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    add_supported(
        entry,
        async_add_entities,
        lambda: (
            FirmwareProfile(entry.runtime_data, "firmware_profile"),
            PowerScheme(entry.runtime_data, "power_scheme"),
            ChargeLimit(entry.runtime_data, "charge_limit"),
            PowerPreset(entry.runtime_data, "preset"),
        ),
    )


class FirmwareProfile(RemoteEntity, SelectEntity):
    """Qualified RedmiBook firmware profile."""

    _attr_options = list(PROFILES)
    _attr_icon = "mdi:speedometer"
    _attr_entity_registry_visible_default = False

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


class ChargeLimit(RemoteEntity, SelectEntity):
    """Select a supported hardware charge target."""

    _attr_options = list(CHARGE_LIMITS)
    _attr_icon = "mdi:battery-lock"

    @property
    def current_option(self) -> str | None:
        value = self.observed(self.key)
        return f"{value}%" if type(value) is int and value in CHARGE_LIMITS.values() else None

    async def async_select_option(self, option: str) -> None:
        if option not in CHARGE_LIMITS:
            raise HomeAssistantError(translation_domain=DOMAIN, translation_key="invalid_option")
        await self.request(self.key, "charge_limit.set", percent=CHARGE_LIMITS[option])


class PowerPreset(RemoteEntity, SelectEntity):
    """Apply an available saved preset and use observed state to show the match."""

    _attr_icon = "mdi:tune-variant"

    def _presets(self) -> dict[str, str]:
        snapshot = self.runtime.client.snapshot
        if snapshot is None or not isinstance(rows := snapshot.capabilities.get("presets"), list):
            return {}
        labels = {}
        for row in rows:
            if not isinstance(row, dict):
                continue
            identifier, name, caption = row.get("id"), row.get("name"), row.get("default_title")
            if isinstance(identifier, str) and 0 < len(identifier) <= 129 and isinstance(name, str):
                title = PRESET_TITLES.get(caption) if type(caption) is int else None
                labels[identifier] = title or name or identifier
        counts = Counter(labels.values())
        return {key: f"{label} ({key})" if counts[label] > 1 else label for key, label in labels.items()}

    @property
    def options(self) -> list[str]:
        return list(self._presets().values())

    @property
    def current_option(self) -> str | None:
        identifier = self.observed(self.key)
        return self._presets().get(identifier) if isinstance(identifier, str) else None

    async def async_select_option(self, option: str) -> None:
        for identifier, label in self._presets().items():
            if option == label:
                await self.request(self.key, "preset.apply", id=identifier)
                return
        raise HomeAssistantError(translation_domain=DOMAIN, translation_key="invalid_option")
