"""Discovery, address recovery, manual setup and reauthentication."""

from __future__ import annotations

import re
from ipaddress import IPv4Address
from typing import Any

import voluptuous as vol
from homeassistant.config_entries import ConfigFlow, ConfigFlowResult
from homeassistant.const import CONF_HOST, CONF_PORT, CONF_TOKEN
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers.selector import TextSelector, TextSelectorConfig, TextSelectorType
from homeassistant.helpers.service_info.dhcp import DhcpServiceInfo
from homeassistant.helpers.service_info.zeroconf import ZeroconfServiceInfo

from .client import AuthenticationFailed, ConnectionFailed, Identity, endpoint
from .const import (
    CONF_DEVICE_NAME,
    CONF_PAIRING_CODE,
    CONF_SERVER_FINGERPRINT,
    DEFAULT_PORT,
    DOMAIN,
    LEGACY_DEVICE_NAME,
)
from .runtime import RedmiBookEntry, make_runtime

CODE_FIELD = TextSelector(TextSelectorConfig(type=TextSelectorType.PASSWORD))
FORM = vol.Schema(
    {
        vol.Required(CONF_HOST): str,
        vol.Required(CONF_PORT, default=DEFAULT_PORT): vol.All(
            vol.Coerce(int), vol.Range(min=1, max=65535)
        ),
        vol.Required(CONF_PAIRING_CODE): CODE_FIELD,
    }
)
DISCOVERY_FORM = vol.Schema({vol.Required(CONF_PAIRING_CODE): CODE_FIELD})
PAIRING_CODE = re.compile(r"rmb([12])\.([A-Za-z0-9_-]{43})\.([a-f0-9]{64})")
SHA256_HEX = re.compile(r"[a-f0-9]{64}")


def _usable_ipv4(address: IPv4Address) -> bool:
    return not (address.is_unspecified or address.is_loopback or address.is_multicast or
                address.is_link_local or address == IPv4Address("255.255.255.255"))


class RedmiBookConfigFlow(ConfigFlow, domain=DOMAIN):
    """Register an independently authenticated laptop."""

    VERSION = 1
    _discovered_address: tuple[str, int] | None = None

    async def async_step_zeroconf(self, discovery_info: ZeroconfServiceInfo) -> ConfigFlowResult:
        device_id = discovery_info.properties.get("id")
        address = next(
            (ip for ip in discovery_info.ip_addresses if isinstance(ip, IPv4Address) and _usable_ipv4(ip)),
            None,
        )
        port = discovery_info.port
        if (
            not isinstance(device_id, str)
            or not SHA256_HEX.fullmatch(device_id)
            or address is None
            or port is None
            or not 1 <= port <= 65535
        ):
            return self.async_abort(reason="invalid_discovery")
        entry = await self.async_set_unique_id(device_id)
        if entry is not None:
            return await self._rediscover(entry, str(address), port)
        self._discovered_address = (str(address), port)
        name = discovery_info.properties.get("name")
        label = name.strip() if isinstance(name, str) else ""
        self.context["title_placeholders"] = {
            "name": label if 0 < len(label) <= 128 and label.isprintable() else f"RedmiBook ({address})"
        }
        return await self.async_step_discovery_confirm()

    async def async_step_dhcp(self, discovery_info: DhcpServiceInfo) -> ConfigFlowResult:
        """Recover a paired laptop from a DHCP address change."""
        try:
            address = IPv4Address(discovery_info.ip)
        except ValueError:
            return self.async_abort(reason="invalid_discovery")
        if not _usable_ipv4(address):
            return self.async_abort(reason="invalid_discovery")
        registry = dr.async_get(self.hass)
        mac = dr.format_mac(discovery_info.macaddress)
        device = registry.async_get_device(connections={(dr.CONNECTION_NETWORK_MAC, mac)})
        if device is None:
            return self.async_abort(reason="invalid_discovery")
        device_id = next((value for domain, value in device.identifiers if domain == DOMAIN), None)
        if device_id is None or not SHA256_HEX.fullmatch(device_id):
            return self.async_abort(reason="invalid_discovery")
        entry = await self.async_set_unique_id(device_id)
        if entry is None or entry.entry_id not in device.config_entries:
            return self.async_abort(reason="invalid_discovery")
        return await self._rediscover(entry, str(address), entry.data[CONF_PORT])

    async def _rediscover(self, entry: RedmiBookEntry, host: str, port: int) -> ConfigFlowResult:
        """Update a known address only after verifying the pinned laptop."""
        original = entry.data
        updates = {CONF_HOST: host, CONF_PORT: port}
        if all(original.get(key) == value for key, value in updates.items()):
            self._abort_if_unique_id_configured()
        fingerprint = original.get(CONF_SERVER_FINGERPRINT)
        if isinstance(fingerprint, str) and SHA256_HEX.fullmatch(fingerprint) and not entry.disabled_by:
            try:
                runtime = await make_runtime(self.hass, {**original, **updates})
                try:
                    await runtime.client.connect(entry.unique_id)
                finally:
                    await runtime.close()
            except (ConnectionFailed, ValueError):
                pass
            else:
                if entry.data is original:
                    self._abort_if_unique_id_configured(updates=updates)
        return self.async_abort(reason="already_configured")

    async def async_step_discovery_confirm(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        if self._discovered_address is None:
            return self.async_abort(reason="invalid_discovery")
        errors: dict[str, str] = {}
        host, port = self._discovered_address
        if user_input is not None:
            try:
                identity, data = await self._validate(
                    {**user_input, CONF_HOST: host, CONF_PORT: port},
                    expected_id=self.unique_id, require_one_time_code=True,
                )
            except AuthenticationFailed:
                errors["base"] = "invalid_auth"
            except ValueError as err:
                errors["base"] = str(err)
            except ConnectionFailed:
                errors["base"] = "pairing_unavailable"
            else:
                self._abort_if_unique_id_configured()
                return self.async_create_entry(title=identity.name, data=data)
        return self.async_show_form(
            step_id="discovery_confirm", data_schema=DISCOVERY_FORM, errors=errors,
            description_placeholders={"host": host},
        )

    async def async_step_user(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        return await self._configure("user", user_input)

    async def async_step_reconfigure(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        return await self._configure("reconfigure", user_input)

    async def async_step_reauth(self, entry_data: dict[str, Any]) -> ConfigFlowResult:
        return await self.async_step_reauth_confirm()

    async def async_step_reauth_confirm(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        return await self._configure("reauth_confirm", user_input)

    async def _configure(
        self, step: str, user_input: dict[str, Any] | None
    ) -> ConfigFlowResult:
        entry = None
        if step == "reconfigure":
            entry = self._get_reconfigure_entry()
        elif step == "reauth_confirm":
            entry = self._get_reauth_entry()
        errors: dict[str, str] = {}
        if user_input is not None:
            try:
                identity, data = await self._validate(
                    user_input, expected_id=entry.unique_id if entry is not None else None
                )
            except AuthenticationFailed:
                errors["base"] = "invalid_auth"
            except ValueError as err:
                errors["base"] = str(err)
            except ConnectionFailed:
                errors["base"] = "cannot_connect"
            else:
                await self.async_set_unique_id(identity.device_id)
                if entry is not None:
                    self._abort_if_unique_id_mismatch()
                    previous = entry.data.get(CONF_DEVICE_NAME, LEGACY_DEVICE_NAME)
                    title = identity.name if entry.title == previous else entry.title
                    return self.async_update_reload_and_abort(entry, data=data, title=title)
                self._abort_if_unique_id_configured()
                return self.async_create_entry(title=identity.name, data=data)
        source = user_input if user_input is not None else entry.data if entry else {}
        # Never send a stored credential back in a form definition.
        suggestions = {key: source[key] for key in (CONF_HOST, CONF_PORT) if key in source}
        return self.async_show_form(
            step_id=step,
            data_schema=self.add_suggested_values_to_schema(FORM, suggestions),
            errors=errors,
        )

    async def _validate(
        self, user_input: dict[str, Any], expected_id: str | None = None,
        *, require_one_time_code: bool = False,
    ) -> tuple[Identity, dict[str, Any]]:
        host, port = user_input[CONF_HOST].strip(), user_input[CONF_PORT]
        try:
            endpoint(host, port)
        except ValueError:
            raise ValueError("invalid_host") from None
        pairing = PAIRING_CODE.fullmatch(user_input[CONF_PAIRING_CODE].strip())
        if pairing is None:
            raise ValueError("invalid_pairing_code")
        version, code, fingerprint = pairing.groups()
        if require_one_time_code and version != "2":
            raise ValueError("invalid_pairing_code")
        if expected_id is None and version == "2" and any(
            entry.data.get(CONF_SERVER_FINGERPRINT) == fingerprint for entry in self._async_current_entries()
        ):
            raise ValueError("already_paired")
        data = {CONF_HOST: host, CONF_PORT: port, CONF_TOKEN: code if version == "1" else "",
                CONF_SERVER_FINGERPRINT: fingerprint}
        runtime = await make_runtime(self.hass, data)
        try:
            if version == "2":
                identity, token = await runtime.client.pair(code, expected_id)
                data[CONF_TOKEN] = token
            else:
                await runtime.client.connect(expected_id)
                identity = runtime.client.identity
                if identity is None:
                    raise ConnectionFailed
            data[CONF_DEVICE_NAME] = identity.name
            return identity, data
        finally:
            await runtime.close()
