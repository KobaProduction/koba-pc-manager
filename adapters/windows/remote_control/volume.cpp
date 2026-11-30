#include "adapters/platform/remote_controls.hpp"
#include <cmath>
#include <endpointvolume.h>
#include <mmdeviceapi.h>
#include <windows.h>

namespace manager::adapters {
namespace {
using application::audio::Observation;
using application::audio::Status;
template <typename T> struct Release {
    void operator()(T *value) const {
        if (value)
            value->Release();
    }
};
template <typename T> using ComPtr = std::unique_ptr<T, Release<T>>;
class Apartment {
  public:
    Apartment() : status_(CoInitializeEx(nullptr, COINIT_MULTITHREADED)) {}
    ~Apartment() {
        if (SUCCEEDED(status_))
            CoUninitialize();
    }
    bool ready() const {
        return SUCCEEDED(status_) || status_ == RPC_E_CHANGED_MODE;
    }

  private:
    HRESULT status_;
};
ComPtr<IAudioEndpointVolume> endpoint() {
    IMMDeviceEnumerator *raw_enumerator{};
    if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_INPROC_SERVER,
                                __uuidof(IMMDeviceEnumerator), reinterpret_cast<void **>(&raw_enumerator))))
        return {};
    const ComPtr<IMMDeviceEnumerator> enumerator(raw_enumerator);
    IMMDevice *raw_device{};
    if (FAILED(enumerator->GetDefaultAudioEndpoint(eRender, eMultimedia, &raw_device)))
        return {};
    const ComPtr<IMMDevice> device(raw_device);
    IAudioEndpointVolume *raw_volume{};
    if (FAILED(device->Activate(__uuidof(IAudioEndpointVolume), CLSCTX_INPROC_SERVER, nullptr,
                                reinterpret_cast<void **>(&raw_volume))))
        return {};
    return ComPtr<IAudioEndpointVolume>(raw_volume);
}
Observation observe(IAudioEndpointVolume &endpoint_volume) {
    float scalar{};
    BOOL muted{};
    if (FAILED(endpoint_volume.GetMasterVolumeLevelScalar(&scalar)) ||
        FAILED(endpoint_volume.GetMute(&muted)) || !std::isfinite(scalar) || scalar < 0 || scalar > 1)
        return {Status::Failed, {}, {}};
    return {Status::Ready, static_cast<unsigned int>(std::lround(scalar * 100.0F)), muted != FALSE};
}
HRESULT change(IAudioEndpointVolume &endpoint_volume, std::optional<unsigned int> percent,
               std::optional<bool> muted) {
    if (percent)
        return endpoint_volume.SetMasterVolumeLevelScalar(static_cast<float>(*percent) / 100.0F, nullptr);
    if (muted)
        return endpoint_volume.SetMute(*muted ? TRUE : FALSE, nullptr);
    return S_OK;
}
Observation verify(IAudioEndpointVolume &endpoint_volume, std::optional<unsigned int> percent,
                   std::optional<bool> muted) {
    auto result = observe(endpoint_volume);
    if ((percent || muted) && (result.status != Status::Ready || (percent && result.percent != percent) ||
                               (muted && result.muted != muted)))
        result.status = Status::Unconfirmed;
    return result;
}
Observation operate(std::optional<unsigned int> percent = {}, std::optional<bool> muted = {}) {
    if (percent && *percent > 100)
        return {Status::InvalidValue, {}, {}};
    const Apartment apartment;
    if (!apartment.ready())
        return {Status::Failed, {}, {}};
    const auto endpoint_volume = endpoint();
    if (!endpoint_volume)
        return {Status::Unavailable, {}, {}};
    const HRESULT changed = change(*endpoint_volume, percent, muted);
    if (FAILED(changed))
        return {changed == E_ACCESSDENIED ? Status::Denied : Status::Failed, {}, {}};
    return verify(*endpoint_volume, percent, muted);
}
class NativeVolume final : public application::audio::VolumePort {
  public:
    Observation read() const override {
        return operate();
    }
    Observation set_percent(unsigned int percent) const override {
        return operate(percent);
    }
    Observation set_muted(bool muted) const override {
        return operate({}, muted);
    }
};
} // namespace
std::shared_ptr<application::audio::VolumePort> make_volume() {
    return std::make_shared<NativeVolume>();
}
} // namespace manager::adapters
