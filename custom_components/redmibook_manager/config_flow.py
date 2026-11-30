"""Manual setup, reconfiguration and token rotation."""

from __future__ import annotations

import re
from typing import Any

import voluptuous as vol
from homeassistant.config_entries import ConfigFlow, ConfigFlowResult
from homeassistant.const import CONF_HOST, CONF_PORT, CONF_TOKEN
from homeassistant.helpers.selector import TextSelector, TextSelectorConfig, TextSelectorType

from .client import AuthenticationFailed, ConnectionFailed, Identity, endpoint
from .const import CONF_PAIRING_CODE, CONF_SERVER_FINGERPRINT, DEFAULT_PORT, DOMAIN
from .runtime import make_runtime

FORM = vol.Schema(
    {
        vol.Required(CONF_HOST): str,
        vol.Required(CONF_PORT, default=DEFAULT_PORT): vol.All(
            vol.Coerce(int), vol.Range(min=1, max=65535)
        ),
        vol.Required(CONF_PAIRING_CODE): TextSelector(
            TextSelectorConfig(type=TextSelectorType.PASSWORD)
        ),
    }
)
PAIRING_CODE = re.compile(r"rmb1\.([A-Za-z0-9_-]{43})\.([a-f0-9]{64})")


class RedmiBookConfigFlow(ConfigFlow, domain=DOMAIN):
    """Register an independently authenticated laptop."""

    VERSION = 1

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
                identity, data = await self._validate(user_input)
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
                    return self.async_update_reload_and_abort(entry, data=data)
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

    async def _validate(self, user_input: dict[str, Any]) -> tuple[Identity, dict[str, Any]]:
        host, port = user_input[CONF_HOST].strip(), user_input[CONF_PORT]
        try:
            endpoint(host, port)
        except ValueError:
            raise ValueError("invalid_host") from None
        pairing = PAIRING_CODE.fullmatch(user_input[CONF_PAIRING_CODE].strip())
        if pairing is None:
            raise ValueError("invalid_pairing_code")
        token, fingerprint = pairing.groups()
        data = {CONF_HOST: host, CONF_PORT: port, CONF_TOKEN: token, CONF_SERVER_FINGERPRINT: fingerprint}
        runtime = await make_runtime(self.hass, data)
        try:
            await runtime.client.connect()
            identity = runtime.client.identity
            if identity is None:
                raise ConnectionFailed
            return identity, data
        finally:
            await runtime.close()
