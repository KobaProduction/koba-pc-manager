use std::ptr;

use koba_domain::{
    Observation,
    controls::{Outcome, Percent},
};
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, ERROR_NOT_FOUND},
        Media::Audio::{
            EDataFlow, ERole, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
            MMDeviceEnumerator, eCapture, eCommunications, eMultimedia, eRender,
        },
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance},
    },
    core::{Error, HRESULT},
};

use crate::native_com::Apartment;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    pub percent: Percent,
    pub muted: bool,
}

pub fn microphone_muted() -> Observation<bool> {
    match with_endpoint(eCapture, eCommunications, mute) {
        Ok(value) => Observation::Ready(value),
        Err(Outcome::Denied) => Observation::Denied,
        Err(Outcome::Unavailable) => Observation::Unavailable,
        Err(_) => Observation::Failed,
    }
}

pub fn set_microphone_muted(desired: bool) -> Outcome {
    checked_change(with_endpoint(eCapture, eCommunications, |endpoint| {
        set_mute(endpoint, desired)?;
        Ok(mute(endpoint).is_ok_and(|observed| observed == desired))
    }))
}

pub fn volume() -> Result<Volume, Outcome> {
    with_endpoint(eRender, eMultimedia, observed_volume)
}

pub fn set_volume(desired: Percent) -> Outcome {
    checked_change(with_endpoint(eRender, eMultimedia, |endpoint| {
        // The volume scalar is constrained by Percent and does not outlive the call.
        #[allow(unsafe_code)]
        unsafe {
            endpoint.SetMasterVolumeLevelScalar(f32::from(desired.get()) / 100.0, ptr::null())
        }?;
        Ok(observed_volume(endpoint).is_ok_and(|observed| observed.percent == desired))
    }))
}

pub fn set_playback_muted(desired: bool) -> Outcome {
    checked_change(with_endpoint(eRender, eMultimedia, |endpoint| {
        set_mute(endpoint, desired)?;
        Ok(mute(endpoint).is_ok_and(|observed| observed == desired))
    }))
}

fn checked_change(result: Result<bool, Outcome>) -> Outcome {
    match result {
        Ok(true) => Outcome::Confirmed,
        Ok(false) => Outcome::Unconfirmed,
        Err(outcome) => outcome,
    }
}

#[allow(unsafe_code)]
fn with_endpoint<T>(
    kind: EDataFlow,
    role: ERole,
    read: impl FnOnce(&IAudioEndpointVolume) -> windows::core::Result<T>,
) -> Result<T, Outcome> {
    let _apartment = Apartment::enter(COINIT_APARTMENTTHREADED).map_err(classify)?;
    // Both interfaces are released before the worker leaves its apartment.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER).map_err(classify)?;
        let device = enumerator
            .GetDefaultAudioEndpoint(kind, role)
            .map_err(classify)?;
        let endpoint = device
            .Activate::<IAudioEndpointVolume>(CLSCTX_INPROC_SERVER, None)
            .map_err(classify)?;
        read(&endpoint).map_err(classify)
    }
}

#[allow(unsafe_code)]
fn mute(endpoint: &IAudioEndpointVolume) -> windows::core::Result<bool> {
    // The endpoint is a live COM interface on its worker thread.
    Ok(unsafe { endpoint.GetMute()? }.as_bool())
}

#[allow(unsafe_code)]
fn set_mute(endpoint: &IAudioEndpointVolume, muted: bool) -> windows::core::Result<()> {
    // The endpoint uses a null event-context GUID for this session-originated command.
    unsafe { endpoint.SetMute(muted, ptr::null()) }
}

#[allow(unsafe_code)]
fn observed_volume(endpoint: &IAudioEndpointVolume) -> windows::core::Result<Volume> {
    // Scalar and mute are authoritative observations from the same endpoint.
    let scalar = unsafe { endpoint.GetMasterVolumeLevelScalar()? };
    if !scalar.is_finite() || !(0.0..=1.0).contains(&scalar) {
        return Err(Error::from_hresult(windows::Win32::Foundation::E_FAIL));
    }
    let percent = Percent::new((scalar * 100.0).round() as u8)
        .ok_or_else(|| Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
    Ok(Volume {
        percent,
        muted: mute(endpoint)?,
    })
}

fn classify(error: Error) -> Outcome {
    match error.code() {
        E_ACCESSDENIED => Outcome::Denied,
        code if code == HRESULT::from_win32(ERROR_NOT_FOUND.0) => Outcome::Unavailable,
        _ => Outcome::Failed,
    }
}
