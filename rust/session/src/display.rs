use std::{mem::size_of, ptr};

use koba_domain::{
    Observation,
    controls::{Outcome, RefreshRate},
};
use windows_sys::Win32::{
    Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    },
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_GEN_FAILURE, ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_SUPPORTED,
        ERROR_SUCCESS, WIN32_ERROR,
    },
    Graphics::Gdi::{
        CDS_TEST, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY,
        ENUM_CURRENT_SETTINGS, EnumDisplaySettingsExW,
    },
};

pub fn internal_refresh() -> Observation<u16> {
    match internal_panel() {
        Ok(panel) => Observation::from_value(
            panel.and_then(|panel| frequency(&panel.mode).map(RefreshRate::get)),
        ),
        Err(ERROR_ACCESS_DENIED) => Observation::Denied,
        Err(ERROR_NOT_SUPPORTED) => Observation::Unsupported,
        Err(_) => Observation::Failed,
    }
}

pub fn snapshot() -> (Observation<u16>, Vec<u16>) {
    match internal_panel() {
        Ok(Some(panel)) => {
            let mode = Observation::from_value(frequency(&panel.mode).map(RefreshRate::get));
            let available = compatible_modes(&panel)
                .unwrap_or_default()
                .into_iter()
                .map(RefreshRate::get)
                .collect();
            (mode, available)
        }
        Ok(None) => (Observation::Unavailable, Vec::new()),
        Err(ERROR_ACCESS_DENIED) => (Observation::Denied, Vec::new()),
        Err(ERROR_NOT_SUPPORTED) => (Observation::Unsupported, Vec::new()),
        Err(_) => (Observation::Failed, Vec::new()),
    }
}

struct Panel {
    name: [u16; 32],
    mode: DEVMODEW,
}

fn internal_panel() -> Result<Option<Panel>, WIN32_ERROR> {
    let paths = active_paths()?;
    let Some(path) = internal_path(&paths) else {
        return Ok(None);
    };
    let name = source_name(path)?;
    Ok(mode_at(&name, ENUM_CURRENT_SETTINGS).map(|mode| Panel { name, mode }))
}

pub fn available_refresh() -> Result<Vec<RefreshRate>, Outcome> {
    let panel = internal_panel()
        .map_err(display_error)?
        .ok_or(Outcome::Unavailable)?;
    compatible_modes(&panel)
}

#[allow(unsafe_code)]
pub fn set_refresh(desired: RefreshRate) -> Outcome {
    let mut panel = match internal_panel() {
        Ok(Some(panel)) => panel,
        Ok(None) => return Outcome::Unavailable,
        Err(status) => return display_error(status),
    };
    match compatible_modes(&panel) {
        Ok(available) if available.contains(&desired) => {}
        Ok(_) => return Outcome::Invalid,
        Err(outcome) => return outcome,
    }
    if frequency(&panel.mode) == Some(desired) {
        return Outcome::Confirmed;
    }
    panel.mode.dmDisplayFrequency = u32::from(desired.get());
    panel.mode.dmFields = DM_DISPLAYFREQUENCY;
    // Verify the exact selected mode before changing it, then read the current mode.
    unsafe {
        if ChangeDisplaySettingsExW(
            panel.name.as_ptr(),
            &panel.mode,
            ptr::null_mut(),
            CDS_TEST,
            ptr::null(),
        ) != DISP_CHANGE_SUCCESSFUL
        {
            return Outcome::Failed;
        }
        if ChangeDisplaySettingsExW(
            panel.name.as_ptr(),
            &panel.mode,
            ptr::null_mut(),
            0,
            ptr::null(),
        ) != DISP_CHANGE_SUCCESSFUL
        {
            return Outcome::Failed;
        }
    }
    if mode_at(&panel.name, ENUM_CURRENT_SETTINGS).and_then(|mode| frequency(&mode))
        == Some(desired)
    {
        Outcome::Confirmed
    } else {
        Outcome::Unconfirmed
    }
}

fn display_error(status: WIN32_ERROR) -> Outcome {
    match status {
        ERROR_ACCESS_DENIED => Outcome::Denied,
        ERROR_NOT_SUPPORTED => Outcome::Unsupported,
        _ => Outcome::Failed,
    }
}

fn compatible_modes(panel: &Panel) -> Result<Vec<RefreshRate>, Outcome> {
    let mut rates = Vec::new();
    for index in 0..4096 {
        let Some(mode) = mode_at(&panel.name, index) else {
            rates.sort_unstable_by_key(|rate: &RefreshRate| rate.get());
            rates.dedup();
            return Ok(rates);
        };
        if same_geometry(&panel.mode, &mode)
            && let Some(rate) = frequency(&mode)
        {
            rates.push(rate);
        }
    }
    Err(Outcome::Failed)
}

#[allow(unsafe_code)]
fn same_geometry(left: &DEVMODEW, right: &DEVMODEW) -> bool {
    // EnumDisplaySettingsExW supplies the display fields of each DEVMODEW.
    unsafe {
        left.dmPelsWidth == right.dmPelsWidth
            && left.dmPelsHeight == right.dmPelsHeight
            && left.dmBitsPerPel == right.dmBitsPerPel
            && left.Anonymous1.Anonymous2.dmDisplayOrientation
                == right.Anonymous1.Anonymous2.dmDisplayOrientation
            && left.Anonymous2.dmDisplayFlags == right.Anonymous2.dmDisplayFlags
    }
}

fn frequency(mode: &DEVMODEW) -> Option<RefreshRate> {
    RefreshRate::new(u16::try_from(mode.dmDisplayFrequency).ok()?)
}

fn internal_path(paths: &[DISPLAYCONFIG_PATH_INFO]) -> Option<&DISPLAYCONFIG_PATH_INFO> {
    let mut internal = paths.iter().filter(|path| {
        matches!(
            path.targetInfo.outputTechnology,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
        ) && paths
            .iter()
            .filter(|other| same_source(path, other))
            .count()
            == 1
    });
    match (internal.next(), internal.next()) {
        (Some(path), None) => Some(path),
        _ => None,
    }
}

fn same_source(left: &DISPLAYCONFIG_PATH_INFO, right: &DISPLAYCONFIG_PATH_INFO) -> bool {
    let left = &left.sourceInfo;
    let right = &right.sourceInfo;
    left.id == right.id
        && left.adapterId.HighPart == right.adapterId.HighPart
        && left.adapterId.LowPart == right.adapterId.LowPart
}

#[allow(unsafe_code)]
fn active_paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>, WIN32_ERROR> {
    // Windows can resize the topology between the size and data calls.
    for _ in 0..3 {
        let mut path_count = 0;
        let mut mode_count = 0;
        let status = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if status != ERROR_SUCCESS {
            return Err(status);
        }
        if path_count == 0 {
            return Ok(Vec::new());
        }
        if path_count > 256 || mode_count == 0 || mode_count > 1024 {
            return Err(ERROR_GEN_FAILURE);
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        // Both in/out counts describe the full initialized arrays.
        let status = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                ptr::null_mut(),
            )
        };
        match status {
            ERROR_SUCCESS if path_count as usize <= paths.len() => {
                paths.truncate(path_count as usize);
                return Ok(paths);
            }
            ERROR_INSUFFICIENT_BUFFER => {}
            ERROR_SUCCESS => return Err(ERROR_GEN_FAILURE),
            error => return Err(error),
        }
    }
    Err(ERROR_INSUFFICIENT_BUFFER)
}

#[allow(unsafe_code)]
fn source_name(path: &DISPLAYCONFIG_PATH_INFO) -> Result<[u16; 32], WIN32_ERROR> {
    let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
            adapterId: path.sourceInfo.adapterId,
            id: path.sourceInfo.id,
        },
        ..Default::default()
    };
    // The full packet begins with the requested header and remains live across the call.
    let status = unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } as WIN32_ERROR;
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    if name.viewGdiDeviceName[0] == 0 || !name.viewGdiDeviceName.contains(&0) {
        return Err(ERROR_GEN_FAILURE);
    }
    Ok(name.viewGdiDeviceName)
}

#[allow(unsafe_code)]
fn mode_at(name: &[u16; 32], index: u32) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // The source name is terminated and dmSize covers the initialized DEVMODEW.
    (unsafe { EnumDisplaySettingsExW(name.as_ptr(), index, &mut mode, 0) } != 0).then_some(mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Devices::Display::DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;

    #[test]
    fn skips_cloned_sources_and_ambiguous_internal_panels() {
        let mut panel = DISPLAYCONFIG_PATH_INFO::default();
        panel.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED;
        let mut external = panel;
        external.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
        assert!(internal_path(&[panel, external]).is_none());
        external.sourceInfo.adapterId.LowPart = 1;
        assert!(internal_path(&[panel, external]).is_some());

        let mut other_panel = panel;
        other_panel.sourceInfo.id = 1;
        assert!(internal_path(&[panel, other_panel]).is_none());
    }
}
