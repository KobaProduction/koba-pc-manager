use std::{mem::size_of, ptr};

use koba_domain::controls::Outcome;
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, LocalFree,
            WIN32_ERROR,
        },
        System::Power::{
            ACCESS_SCHEME, PowerEnumerate, PowerGetActiveScheme, PowerReadFriendlyName,
            PowerSetActiveScheme,
        },
    },
    core::GUID,
};

pub struct PowerSchemes {
    pub active: String,
    pub entries: Vec<(String, String)>,
}

pub fn observe() -> Result<PowerSchemes, Outcome> {
    let active = guid_text(&active()?);
    let entries = enumerate()?
        .into_iter()
        .map(|id| {
            let text = guid_text(&id);
            let label = friendly(&id).unwrap_or_else(|| text.clone());
            (text, label)
        })
        .collect();
    Ok(PowerSchemes { active, entries })
}

#[allow(unsafe_code)]
pub fn select(requested: &str) -> Outcome {
    let choices = match enumerate() {
        Ok(items) => items,
        Err(outcome) => return outcome,
    };
    let Some(choice) = choices
        .iter()
        .find(|id| guid_text(id).eq_ignore_ascii_case(requested))
    else {
        return Outcome::Invalid;
    };
    let is_active = || active().is_ok_and(|observed| guid_text(&observed) == guid_text(choice));
    if is_active() {
        return Outcome::Confirmed;
    }
    // The chosen GUID comes from the current native scheme catalog.
    let result = unsafe { PowerSetActiveScheme(ptr::null_mut(), choice) };
    if result != ERROR_SUCCESS {
        return map_error(result);
    }
    if is_active() {
        Outcome::Confirmed
    } else {
        Outcome::Unconfirmed
    }
}

#[allow(unsafe_code)]
fn enumerate() -> Result<Vec<GUID>, Outcome> {
    let mut entries = Vec::new();
    for index in 0..128 {
        let mut id = GUID::from_u128(0);
        let mut bytes = size_of::<GUID>() as u32;
        // The PowerEnumerate ACCESS_SCHEME result is one GUID.
        let result = unsafe {
            PowerEnumerate(
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ACCESS_SCHEME,
                index,
                ptr::from_mut(&mut id).cast(),
                &mut bytes,
            )
        };
        match result {
            ERROR_NO_MORE_ITEMS => return Ok(entries),
            ERROR_SUCCESS if bytes as usize == size_of::<GUID>() => entries.push(id),
            other => return Err(map_error(other)),
        }
    }
    Err(Outcome::Failed)
}

#[allow(unsafe_code)]
fn active() -> Result<GUID, Outcome> {
    let mut value = ptr::null_mut();
    // The API allocates the current scheme's GUID in the local allocator.
    let status = unsafe { PowerGetActiveScheme(ptr::null_mut(), &mut value) };
    if status != ERROR_SUCCESS || value.is_null() {
        return Err(map_error(status));
    }
    let id = unsafe { value.read() };
    unsafe { LocalFree(value.cast()) };
    Ok(id)
}

#[allow(unsafe_code)]
fn friendly(id: &GUID) -> Option<String> {
    let mut size = 0;
    // First request the byte length, then pass an aligned UTF-16 destination.
    let status = unsafe {
        PowerReadFriendlyName(
            ptr::null_mut(),
            id,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            &mut size,
        )
    };
    if !matches!(status, ERROR_SUCCESS | ERROR_MORE_DATA) || size == 0 || size > 4096 {
        return None;
    }
    let mut buffer = vec![0_u16; (size as usize).div_ceil(2) + 1];
    let status = unsafe {
        PowerReadFriendlyName(
            ptr::null_mut(),
            id,
            ptr::null(),
            ptr::null(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let length = buffer.iter().position(|unit| *unit == 0)?;
    (length != 0).then(|| String::from_utf16_lossy(&buffer[..length]))
}

fn guid_text(id: &GUID) -> String {
    let [a, b, c, d, e, f, g, h] = id.data4;
    format!(
        "{{{:08x}-{:04x}-{:04x}-{a:02x}{b:02x}-{c:02x}{d:02x}{e:02x}{f:02x}{g:02x}{h:02x}}}",
        id.data1, id.data2, id.data3,
    )
}

fn map_error(status: WIN32_ERROR) -> Outcome {
    if status == ERROR_ACCESS_DENIED {
        Outcome::Denied
    } else {
        Outcome::Failed
    }
}
