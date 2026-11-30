"""Internal panel brightness control."""

from homeassistant.components.number import NumberEntity, NumberMode
from homeassistant.const import PERCENTAGE
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .entity import RemoteEntity, add_supported
from .runtime import RedmiBookEntry

PARALLEL_UPDATES = 0


async def async_setup_entry(
    hass: HomeAssistant, entry: RedmiBookEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    add_supported(entry, async_add_entities, lambda: (Brightness(entry.runtime_data, "brightness"),))


class Brightness(RemoteEntity, NumberEntity):
    """Project the observed brightness and send an absolute setpoint."""

    _attr_icon = "mdi:brightness-6"
    _attr_mode = NumberMode.SLIDER
    _attr_native_min_value = 0
    _attr_native_max_value = 100
    _attr_native_step = 1
    _attr_native_unit_of_measurement = PERCENTAGE

    @property
    def native_value(self) -> float | None:
        value = self.observed("brightness")
        return value if type(value) is int and 0 <= value <= 100 else None

    async def async_set_native_value(self, value: float) -> None:
        await self.request("brightness", "brightness.set", percent=round(value))
