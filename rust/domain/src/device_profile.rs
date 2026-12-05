/// Hardware identity observed by the OS. Firmware compatibility is evaluated separately.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceProfile {
    pub manufacturer: String,
    pub model: String,
    pub board_model: String,
    pub bios_vendor: String,
    pub bios_version: String,
    pub bios_date: String,
    pub controller_version: String,
}
