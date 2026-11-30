"""Observed laptop telemetry presented to the Home Assistant recorder."""

from math import isfinite

from homeassistant.components.sensor import SensorDeviceClass, SensorEntity, SensorEntityDescription, SensorStateClass
from homeassistant.const import PERCENTAGE, UnitOfInformation, UnitOfPower
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .entity import RemoteEntity, add_supported
from .runtime import RedmiBookEntry, Runtime

PARALLEL_UPDATES = 0
SENSORS = (
    ("cpu_percent", PERCENTAGE, None, "mdi:cpu-64-bit"),
    ("memory_used_bytes", UnitOfInformation.BYTES, SensorDeviceClass.DATA_SIZE, "mdi:memory"),
    ("memory_total_bytes", UnitOfInformation.BYTES, SensorDeviceClass.DATA_SIZE, "mdi:memory"),
    ("memory_percent", PERCENTAGE, None, "mdi:memory"),
    ("battery_percent", PERCENTAGE, SensorDeviceClass.BATTERY, None),
    ("battery_power_watts", UnitOfPower.WATT, SensorDeviceClass.POWER, None),
)


async def async_setup_entry(
    hass: HomeAssistant, entry: RedmiBookEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    add_supported(
        entry,
        async_add_entities,
        lambda: (LaptopSensor(entry.runtime_data, *fields) for fields in SENSORS),
    )


class LaptopSensor(RemoteEntity, SensorEntity):
    """Expose sensor data with their actual units and sign."""

    def __init__(
        self, runtime: Runtime, key: str, unit: str,
        device_class: SensorDeviceClass | None, icon: str | None,
    ) -> None:
        super().__init__(runtime, key)
        self.entity_description = SensorEntityDescription(
            key=key,
            translation_key=key,
            native_unit_of_measurement=unit,
            device_class=device_class,
            icon=icon,
            state_class=SensorStateClass.MEASUREMENT,
        )

    @property
    def supported(self) -> bool:
        if self.key == "memory_percent":
            return self.can_read("memory_used_bytes") and self.can_read("memory_total_bytes")
        return self.can_read(self.key)

    @property
    def native_value(self) -> int | float | None:
        if self.key == "memory_percent":
            used = self.observed("memory_used_bytes")
            total = self.observed("memory_total_bytes")
            if type(used) is int and type(total) is int and 0 <= used <= total and total > 0:
                return round(100 * used / total, 1)
            return None
        value = self.observed(self.key)
        if type(value) is int or (type(value) is float and isfinite(value)):
            return value
        return None
