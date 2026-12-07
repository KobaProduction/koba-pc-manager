"""AC and charging observations."""

from homeassistant.components.binary_sensor import BinarySensorDeviceClass, BinarySensorEntity, BinarySensorEntityDescription
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .entity import RemoteEntity, add_supported
from .runtime import RedmiBookEntry, Runtime

PARALLEL_UPDATES = 0
SENSORS = (
    ("ac_online", BinarySensorDeviceClass.PLUG),
    ("battery_charging", BinarySensorDeviceClass.BATTERY_CHARGING),
    ("nfc_field", None),
)


async def async_setup_entry(
    hass: HomeAssistant, entry: RedmiBookEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    add_supported(
        entry,
        async_add_entities,
        lambda: (LaptopBinarySensor(entry.runtime_data, *fields) for fields in SENSORS),
    )


class LaptopBinarySensor(RemoteEntity, BinarySensorEntity):
    """Keep missing observations unknown even when the device is online."""

    def __init__(self, runtime: Runtime, key: str, device_class: BinarySensorDeviceClass | None) -> None:
        super().__init__(runtime, key)
        self.entity_description = BinarySensorEntityDescription(
            key=key,
            translation_key=key,
            device_class=device_class,
            icon="mdi:nfc" if key == "nfc_field" else None,
            entity_registry_visible_default=key != "battery_charging",
        )

    @property
    def supported(self) -> bool:
        return self.can_read(self.key)

    @property
    def is_on(self) -> bool | None:
        value = self.observed(self.key)
        return value if type(value) is bool else None
