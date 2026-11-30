"""RedmiBook Manager integration for Home Assistant."""

import ssl

from homeassistant.const import Platform
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import ConfigEntryAuthFailed, ConfigEntryNotReady

from .client import AuthenticationFailed, ConnectionFailed
from .runtime import RedmiBookEntry, make_runtime

PLATFORMS = (
    Platform.BINARY_SENSOR,
    Platform.BUTTON,
    Platform.MEDIA_PLAYER,
    Platform.NUMBER,
    Platform.SELECT,
    Platform.SENSOR,
)


async def async_setup_entry(hass: HomeAssistant, entry: RedmiBookEntry) -> bool:
    """Authenticate and create the device's entities."""
    try:
        runtime = await make_runtime(hass, entry.data)
    except (ValueError, ssl.SSLError) as err:
        raise ConfigEntryNotReady("Invalid RedmiBook Manager TLS configuration") from err
    try:
        await runtime.client.connect(entry.unique_id)
        entry.runtime_data = runtime
        await hass.config_entries.async_forward_entry_setups(entry, PLATFORMS)
        runtime.start(entry)
    except AuthenticationFailed as err:
        await runtime.close()
        raise ConfigEntryAuthFailed("RedmiBook Manager denied access") from err
    except ConnectionFailed as err:
        await runtime.close()
        raise ConfigEntryNotReady("Could not connect to RedmiBook Manager") from err
    except BaseException:
        await runtime.close()
        raise
    return True


async def async_unload_entry(hass: HomeAssistant, entry: RedmiBookEntry) -> bool:
    """Unload the device and close the local push session."""
    if not await hass.config_entries.async_unload_platforms(entry, PLATFORMS):
        return False
    await entry.runtime_data.close()
    return True
