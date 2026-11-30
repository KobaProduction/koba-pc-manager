"""Current media session and default playback endpoint."""

from homeassistant.components.media_player import (
    MediaPlayerDeviceClass,
    MediaPlayerEntity,
    MediaPlayerEntityFeature,
    MediaPlayerState,
)
from homeassistant.core import HomeAssistant
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback

from .entity import RemoteEntity, add_supported
from .runtime import RedmiBookEntry

PARALLEL_UPDATES = 0

FEATURES = (
    ("volume", MediaPlayerEntityFeature.VOLUME_SET),
    ("mute", MediaPlayerEntityFeature.VOLUME_MUTE),
    ("media_play", MediaPlayerEntityFeature.PLAY),
    ("media_pause", MediaPlayerEntityFeature.PAUSE),
    ("media_next", MediaPlayerEntityFeature.NEXT_TRACK),
    ("media_previous", MediaPlayerEntityFeature.PREVIOUS_TRACK),
)
PLAYBACK = {
    "playing": MediaPlayerState.PLAYING,
    "paused": MediaPlayerState.PAUSED,
    "stopped": MediaPlayerState.IDLE,
}


async def async_setup_entry(
    hass: HomeAssistant, entry: RedmiBookEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    add_supported(entry, async_add_entities, lambda: (LaptopMedia(entry.runtime_data, "media"),))


class LaptopMedia(RemoteEntity, MediaPlayerEntity):
    """Control audio and media only when the laptop advertises support."""

    _attr_device_class = MediaPlayerDeviceClass.SPEAKER

    @property
    def supported(self) -> bool:
        return bool(self.supported_features)

    @property
    def supported_features(self) -> MediaPlayerEntityFeature:
        features = MediaPlayerEntityFeature(0)
        for capability, flag in FEATURES:
            if self.can_control(capability):
                features |= flag
        return features

    @property
    def state(self) -> MediaPlayerState | None:
        value = self.observed("playback")
        if isinstance(value, str) and value in PLAYBACK:
            return PLAYBACK[value]
        return MediaPlayerState.ON if self.available else None

    @property
    def volume_level(self) -> float | None:
        value = self.observed("volume")
        return value / 100 if type(value) is int and 0 <= value <= 100 else None

    @property
    def is_volume_muted(self) -> bool | None:
        value = self.observed("muted")
        return value if type(value) is bool else None

    async def async_set_volume_level(self, volume: float) -> None:
        await self.request("volume", "volume.set", percent=round(volume * 100))

    async def async_mute_volume(self, mute: bool) -> None:
        await self.request("mute", "volume.mute", muted=mute)

    async def async_media_play(self) -> None:
        await self.request("media_play", "media.play")

    async def async_media_pause(self) -> None:
        await self.request("media_pause", "media.pause")

    async def async_media_next_track(self) -> None:
        await self.request("media_next", "media.next")

    async def async_media_previous_track(self) -> None:
        await self.request("media_previous", "media.previous")
