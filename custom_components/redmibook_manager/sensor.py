"""Observed laptop telemetry presented to the Home Assistant recorder."""

from math import isfinite

from homeassistant.components.sensor import SensorDeviceClass, SensorEntity, SensorEntityDescription, SensorStateClass
from homeassistant.const import PERCENTAGE, UnitOfInformation, UnitOfPower
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .entity import RemoteEntity, add_supported
from .runtime import RedmiBookEntry, Runtime

PARALLEL_UPDATES = 0
BATTERY_POWER_DISPLAY_PRECISION = 1

SENSORS = (
    SensorEntityDescription(
        key="cpu_percent",
        native_unit_of_measurement=PERCENTAGE,
        suggested_display_precision=1,
        icon="mdi:cpu-64-bit",
    ),
    SensorEntityDescription(
        key="memory_used_bytes",
        native_unit_of_measurement=UnitOfInformation.BYTES,
        suggested_unit_of_measurement=UnitOfInformation.GIGABYTES,
        suggested_display_precision=3,
        device_class=SensorDeviceClass.DATA_SIZE,
        entity_registry_visible_default=False,
        icon="mdi:memory",
    ),
    SensorEntityDescription(
        key="memory_total_bytes",
        native_unit_of_measurement=UnitOfInformation.BYTES,
        suggested_unit_of_measurement=UnitOfInformation.GIGABYTES,
        suggested_display_precision=3,
        device_class=SensorDeviceClass.DATA_SIZE,
        entity_registry_visible_default=False,
        icon="mdi:memory",
    ),
    SensorEntityDescription(
        key="memory_percent",
        native_unit_of_measurement=PERCENTAGE,
        suggested_display_precision=1,
        icon="mdi:memory",
    ),
    SensorEntityDescription(
        key="battery_percent",
        native_unit_of_measurement=PERCENTAGE,
        device_class=SensorDeviceClass.BATTERY,
    ),
    SensorEntityDescription(
        key="battery_power_watts",
        native_unit_of_measurement=UnitOfPower.WATT,
        suggested_display_precision=BATTERY_POWER_DISPLAY_PRECISION,
        device_class=SensorDeviceClass.POWER,
    ),
    SensorEntityDescription(
        key="battery_wear_percent",
        native_unit_of_measurement=PERCENTAGE,
        suggested_display_precision=1,
        icon="mdi:battery-heart-variant",
    ),
)


async def async_setup_entry(
    hass: HomeAssistant, entry: RedmiBookEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    add_supported(
        entry,
        async_add_entities,
        lambda: (LaptopSensor(entry.runtime_data, description) for description in SENSORS),
    )


class LaptopSensor(RemoteEntity, SensorEntity):
    """Expose sensor data with their actual units and sign."""

    _attr_state_class = SensorStateClass.MEASUREMENT

    def __init__(self, runtime: Runtime, description: SensorEntityDescription) -> None:
        super().__init__(runtime, description.key)
        self.entity_description = description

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
                return 100 * used / total
            return None
        value = self.observed(self.key)
        if type(value) is int or (type(value) is float and isfinite(value)):
            if self.key == "battery_power_watts":
                # Normalize readings that Home Assistant would display as zero.
                if round(value, BATTERY_POWER_DISPLAY_PRECISION) == 0:
                    return 0
                # The wire protocol uses positive discharge. Display positive charging.
                return -value
            return value
        return None
