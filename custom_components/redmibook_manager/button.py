"""One-way session lock and normal shutdown actions."""

from homeassistant.components.button import ButtonEntity, ButtonEntityDescription
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .entity import RemoteEntity, add_supported
from .runtime import RedmiBookEntry, Runtime

PARALLEL_UPDATES = 0
BUTTONS = (
    ("lock", "allow_lock", "session.lock", "mdi:lock"),
    ("shutdown", "allow_shutdown", "system.shutdown", "mdi:power"),
)


async def async_setup_entry(
    hass: HomeAssistant, entry: RedmiBookEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    add_supported(
        entry,
        async_add_entities,
        lambda: (LaptopButton(entry.runtime_data, *fields) for fields in BUTTONS),
    )


class LaptopButton(RemoteEntity, ButtonEntity):
    """Expose a granted laptop action through button.press."""

    def __init__(self, runtime: Runtime, key: str, grant: str, action: str, icon: str) -> None:
        super().__init__(runtime, key)
        self.entity_description = ButtonEntityDescription(key=key, translation_key=key, icon=icon)
        self._grant = grant
        self._action = action

    @property
    def supported(self) -> bool:
        return self.can_control(self.key, self._grant)

    async def async_press(self) -> None:
        await self.request(self.key, self._action, self._grant)
