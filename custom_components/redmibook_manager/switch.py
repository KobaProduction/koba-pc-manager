"""Switch the qualified manual energy-saver override."""

from homeassistant.components.switch import SwitchEntity
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .entity import RemoteEntity, add_supported
from .runtime import RedmiBookEntry

PARALLEL_UPDATES = 0


async def async_setup_entry(
    hass: HomeAssistant, entry: RedmiBookEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    add_supported(entry, async_add_entities, lambda: (EnergySaver(entry.runtime_data, "energy_saver"),))


class EnergySaver(RemoteEntity, SwitchEntity):
    """Report and control the observed energy-saver state."""

    _attr_icon = "mdi:leaf"

    @property
    def is_on(self) -> bool | None:
        value = self.observed(self.key)
        return value if type(value) is bool else None

    async def async_turn_on(self, **kwargs) -> None:
        await self.request(self.key, "energy_saver.set", enabled=True)

    async def async_turn_off(self, **kwargs) -> None:
        await self.request(self.key, "energy_saver.set", enabled=False)
